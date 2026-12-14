//! 归档浏览的出参计划：`list` / `test` 信封的回读、给引擎的参数、内容清单的次序 / 筛选 / 封顶。
//! 全是纯函数，单测守着；画面在 view.rs，状态在 state.rs。

use crate::engine::Reply;
use crate::format::human_size;
use crate::tasks::spawn_failure;

/// 内容清单最多画这么多行——十万条的归档也只画前 500 条，其余的靠筛选找
pub const ROW_CAP: usize = 500;

/// 校验没通过时最多亮出几条没通过的明细，其余的只报个数
pub const FAILURES_SHOWN: usize = 3;

/// 条目多到一屏放不下（约 30 行）才出筛选框
pub const FILTER_THRESHOLD: usize = 30;

/// `zpack list`：内容清单
pub const LIST_COMMAND: &str = "list";

/// `zpack test`：完整性校验
pub const TEST_COMMAND: &str = "test";

/// 体检没成时的两句兜底
const UNAVAILABLE: &str = "预览不可用";
const UNREADABLE: &str = "无法读取归档";

/// 引擎说「这种格式没有内容清单」时的那几个字（单文件压缩流 / uuencode）
const NO_LISTING: &str = "没有内容清单";

/// 引擎没列成时点名加密的那几个字（加密头的 7z 没密码连条目都列不出，带不出加密标记）
const LOCKED: &str = "归档已加密";

/// 密码给错时引擎原因里的那几个字——归档当然是加密的
const WRONG_PASSWORD: &str = "密码错误";

/// 归档里的一条
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// 归档里的路径（分隔符恒为 `/`）
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    pub encrypted: bool,
}

impl Entry {
    /// 清单里显示的名字：文件夹补上尾斜杠（zip 的目录条目不带、tar 的带——画成同一个样子）
    pub fn label(&self) -> String {
        if self.is_dir && !self.name.ends_with('/') {
            format!("{}/", self.name)
        } else {
            self.name.clone()
        }
    }

    /// 行尾的体积：文件是人读体积，文件夹留空
    pub fn size_label(&self) -> String {
        if self.is_dir {
            String::new()
        } else {
            human_size(self.size)
        }
    }
}

/// 内容清单（`zpack list` 的信封）
#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    /// 格式（zip / tar.gz / 7z / rar …，魔数识别）
    pub format: String,
    pub file_count: u64,
    pub dir_count: u64,
    /// 解压后的总大小
    pub total_bytes: u64,
    pub archive_size: u64,
    pub encrypted: bool,
    /// 按路径排好序的全部条目（画的时候才封顶）
    pub entries: Vec<Entry>,
    /// 没列成的原因；空串 = 成功
    pub error: String,
}

impl Listing {
    fn failed(error: String) -> Listing {
        Listing {
            format: String::new(),
            file_count: 0,
            dir_count: 0,
            total_bytes: 0,
            archive_size: 0,
            encrypted: false,
            entries: Vec::new(),
            error,
        }
    }

    /// 体检行的话：格式、文件数、解压后的体积、归档的体积；带文件夹与加密的各加一句
    pub fn text(&self) -> String {
        if !self.error.is_empty() {
            return self.error.clone();
        }
        let mut text = format!(
            "{} · {} 个文件",
            self.format.to_uppercase(),
            self.file_count
        );
        if self.dir_count > 0 {
            text.push_str(&format!(" · {} 个文件夹", self.dir_count));
        }
        text.push_str(&format!(
            " · 解压后 {} · 归档 {}",
            human_size(self.total_bytes),
            human_size(self.archive_size)
        ));
        if self.encrypted {
            text.push_str(" · 已加密");
        }
        text
    }

    /// 体检没成，但原因是「这种格式没有内容清单」（单文件压缩流 / uuencode）：文件没坏，
    /// 不拿红字吓人
    pub fn has_no_listing(&self) -> bool {
        self.error.contains(NO_LISTING)
    }

    /// 密码行要不要直说「归档已加密」：清单带了加密标记，或者没列成的原因里点名了加密 /
    /// 密码（加密头的归档没密码列不出清单，从清单上看不出它加没加密）
    pub fn needs_password(&self) -> bool {
        self.encrypted || self.error.contains(LOCKED) || self.error.contains(WRONG_PASSWORD)
    }
}

/// 校验归档的结论
#[derive(Clone, Debug, PartialEq)]
pub enum Check {
    /// 还没校验过
    Idle,
    Running,
    /// 全部通过，校验了 N 个条目
    Passed(u64),
    /// 没通过：一句话结论 + 没通过的明细
    Failed {
        message: String,
        failures: Vec<String>,
    },
}

impl Check {
    /// 正在校验
    pub fn is_running(&self) -> bool {
        matches!(self, Check::Running)
    }
}

/// 这一刻画得出来的行
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visible {
    /// 画出来的（最多 [`ROW_CAP`] 条）
    pub rows: Vec<Entry>,
    /// 符合筛选词的总数（没筛就是条目总数）
    pub matching: usize,
    /// 符合、却没画出来的条数
    pub hidden: usize,
}

/// 一条 `list` 的结果 → 内容清单。命令没跑起来（引擎找不到、起不来）与引擎报错都是没列成，
/// 原因照搬；其它一律「预览不可用」，成功却读不出格式是「无法读取归档」
pub fn listing_of(outcome: Result<&Reply, &str>) -> Listing {
    match outcome {
        Err(reason) => Listing::failed(if reason.is_empty() {
            UNAVAILABLE.to_owned()
        } else {
            reason.to_owned()
        }),
        Ok(reply) if !reply.is_ok() => Listing::failed(
            reply
                .error_info
                .clone()
                .unwrap_or_else(|| UNAVAILABLE.to_owned()),
        ),
        // 成功了却没有格式一项：当没列成
        Ok(reply) => match reply.data_value().filter(|data| data["format"].is_string()) {
            None => Listing::failed(UNREADABLE.to_owned()),
            Some(data) => Listing {
                format: data["format"].as_str().unwrap_or_default().to_owned(),
                file_count: count_of(&data, "file_count"),
                dir_count: count_of(&data, "dir_count"),
                total_bytes: count_of(&data, "total_uncompressed"),
                archive_size: count_of(&data, "archive_size"),
                encrypted: data["encrypted"].as_bool().unwrap_or(false),
                entries: sorted(
                    data["entries"]
                        .as_array()
                        .map(|items| items.iter().filter_map(entry_of).collect())
                        .unwrap_or_default(),
                ),
                error: String::new(),
            },
        },
    }
}

fn count_of(data: &serde_json::Value, name: &str) -> u64 {
    data[name].as_u64().unwrap_or(0)
}

/// 信封里的一条条目；没有名字的不算
fn entry_of(item: &serde_json::Value) -> Option<Entry> {
    Some(Entry {
        name: item["name"].as_str()?.to_owned(),
        size: item["size"].as_u64().unwrap_or(0),
        is_dir: item["is_dir"].as_bool().unwrap_or(false),
        encrypted: item["encrypted"].as_bool().unwrap_or(false),
    })
}

/// 内容清单按路径逐段排（不分大小写）：文件夹排在同名的文件前面，展开来是文件管理器里的次序。
/// 引擎给的是归档里的存储次序——十万条的包照那个次序找不着东西
fn sorted(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_by_cached_key(|entry| path_key(&entry.name));
    entries
}

fn path_key(name: &str) -> Vec<String> {
    name.split('/').map(str::to_lowercase).collect()
}

/// 筛选词（不分大小写的子串）；空串与纯空白都等于不筛
fn matches(name: &str, query: &str) -> bool {
    let query = query.trim();
    query.is_empty() || name.to_lowercase().contains(&query.to_lowercase())
}

/// 按筛选词挑出这一刻画的行：先筛后排，封顶 [`ROW_CAP`]，数出没画出来的
pub fn visible(entries: &[Entry], query: &str) -> Visible {
    let matching: Vec<&Entry> = entries
        .iter()
        .filter(|entry| matches(&entry.name, query))
        .collect();
    let hidden = matching.len().saturating_sub(ROW_CAP);
    Visible {
        rows: matching[..matching.len() - hidden]
            .iter()
            .map(|entry| (*entry).clone())
            .collect(),
        matching: matching.len(),
        hidden,
    }
}

/// 内容清单卡的头行：筛着的时候写「符合的 / 全部的」
pub fn header(visible: &Visible, total: usize, query: &str) -> String {
    if query.trim().is_empty() {
        format!("内容清单 · {total} 条")
    } else {
        format!("内容清单 · {} / {total} 条", visible.matching)
    }
}

/// 筛选落空时清单里的一句话
pub fn nothing_matches(query: &str) -> String {
    format!("没有名字里带「{}」的条目", query.trim())
}

/// 清单封顶时的脚注；画得下就没有
pub fn footnote(visible: &Visible, query: &str) -> Option<String> {
    if visible.hidden == 0 {
        return None;
    }
    let query = query.trim();
    Some(if query.is_empty() {
        format!(
            "…仅显示前 {ROW_CAP} 条，共 {} 条（上面的筛选框找其余的）",
            visible.matching
        )
    } else {
        format!("…还有 {} 条符合「{query}」", visible.hidden)
    })
}

/// 一条 `test` 的结果 → 校验的结论。判定类失败（带明细）与打都打不开（只有原因）都是没通过
pub fn check_of(outcome: Result<&Reply, &str>) -> Check {
    match outcome {
        Err(reason) => Check::Failed {
            message: spawn_failure(reason),
            failures: Vec::new(),
        },
        Ok(reply) => {
            let failures: Vec<String> = reply
                .data_value()
                .and_then(|data| {
                    data["failures"].as_array().map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_owned))
                            .collect()
                    })
                })
                .unwrap_or_default();
            if reply.is_ok() && failures.is_empty() {
                return Check::Passed(reply.data_u64("tested_entries").unwrap_or(0));
            }
            Check::Failed {
                message: if failures.is_empty() {
                    reply
                        .error_info
                        .clone()
                        .unwrap_or_else(|| UNAVAILABLE.to_owned())
                } else {
                    format!("{} 处没通过", failures.len())
                },
                failures,
            }
        }
    }
}

/// 没通过的明细里没亮出来的那几条只报个数；都亮了就没有
pub fn unshown_failures(failures: &[String]) -> Option<String> {
    failures
        .len()
        .checked_sub(FAILURES_SHOWN)
        .filter(|rest| *rest > 0)
        .map(|rest| format!("…另有 {rest} 条没通过的明细"))
}

/// 给引擎的参数：`<命令> <归档>`，密码非空才带
pub fn arguments(command: &str, archive: &str, password: &str) -> Vec<String> {
    let mut arguments: Vec<String> = vec![command.to_owned(), archive.to_owned()];
    if !password.is_empty() {
        arguments.push("--password".to_owned());
        arguments.push(password.to_owned());
    }
    arguments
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

    /// 一条条目
    fn entry(name: &str, size: u64, is_dir: bool) -> Entry {
        Entry {
            name: name.to_owned(),
            size,
            is_dir,
            encrypted: false,
        }
    }

    /// 列成功：格式、文件数、解压后的体积、归档的体积；文件夹与加密各加一句。条目按路径逐段排，
    /// 文件夹排在同名文件前面，不分大小写
    #[test]
    fn a_listing_reads_the_envelope_and_sorts_by_path() {
        let listing = listing_of(Ok(&reply(
            0,
            Some(
                r#"{"format":"tar.gz","entry_count":6,"file_count":4,"dir_count":2,"total_uncompressed":3145728,"total_compressed":0,"archive_size":20480,"compression_ratio":0.01,"encrypted":false,"entries":[{"name":"src/b.txt","size":8,"compressed_size":0,"is_dir":false,"encrypted":false},{"name":"SRC/","size":0,"is_dir":true,"encrypted":false},{"name":"readme.md","size":1048576,"is_dir":false,"encrypted":false},{"name":"src/Zeta.txt","size":3,"is_dir":false,"encrypted":false},{"name":"src/a.txt","size":6,"is_dir":false,"encrypted":false},{"name":"src/","size":0,"is_dir":true,"encrypted":false}]}"#,
            ),
            None,
        )));
        assert_eq!(listing.error, "");
        assert_eq!(
            listing.text(),
            "TAR.GZ · 4 个文件 · 2 个文件夹 · 解压后 3MB · 归档 20KB"
        );
        assert_eq!(
            listing
                .entries
                .iter()
                .map(|entry| entry.label())
                .collect::<Vec<_>>(),
            [
                "readme.md",
                "SRC/",
                "src/",
                "src/a.txt",
                "src/b.txt",
                "src/Zeta.txt",
            ],
            "文件夹排在同名文件前面；同一段里不分大小写按字母排"
        );

        let locked = listing_of(Ok(&reply(
            0,
            Some(
                r#"{"format":"zip","file_count":1,"dir_count":0,"total_uncompressed":0,"archive_size":554,"encrypted":true,"entries":[{"name":"a.txt","size":0,"is_dir":false,"encrypted":true}]}"#,
            ),
            None,
        )));
        assert_eq!(
            locked.text(),
            "ZIP · 1 个文件 · 解压后 0B · 归档 554B · 已加密"
        );
        assert!(locked.entries[0].encrypted);
        assert_eq!(locked.entries[0].size_label(), "0B");
        assert!(!locked.has_no_listing());
    }

    /// 没列成：引擎的原因照搬（加密头的 7z、截断的 zip）；没有条目清单的格式不是文件坏了；
    /// 读不出格式、没有原因时各有兜底
    #[test]
    fn a_failed_listing_keeps_the_engine_verdict() {
        let locked = listing_of(Ok(&reply(
            1,
            None,
            Some("无法读取 7z 归档: 归档已加密（7z）：需要 --password 提供密码"),
        )));
        assert_eq!(
            locked.text(),
            "无法读取 7z 归档: 归档已加密（7z）：需要 --password 提供密码"
        );
        assert!(!locked.has_no_listing());
        assert!(
            locked.needs_password(),
            "没列出来也知道它加了密——密码行的提示要说到位"
        );

        let wrong_password = listing_of(Ok(&reply(
            1,
            None,
            Some("无法读取 7z 归档: 密码错误或归档损坏"),
        )));
        assert!(wrong_password.needs_password());

        let truncated = listing_of(Ok(&reply(
            1,
            None,
            Some("无法读取 zip 归档: 数据损坏（CRC 不符）"),
        )));
        assert!(!truncated.needs_password(), "文件坏了不是加密");

        let stream = listing_of(Ok(&reply(
            1,
            None,
            Some("gzip 格式是单个文件的压缩流，没有内容清单——可以直接解压或校验"),
        )));
        assert!(stream.has_no_listing(), "单文件压缩流没有清单，不是坏了");

        assert_eq!(
            listing_of(Ok(&reply(1, None, None))).error,
            "预览不可用",
            "失败了却没说原因"
        );
        assert_eq!(
            listing_of(Ok(&reply(0, None, None))).error,
            "无法读取归档",
            "成功了却什么都没带"
        );
        assert_eq!(
            listing_of(Ok(&reply(0, Some(r#"{"file_count":1}"#), None))).error,
            "无法读取归档",
            "成功了却没有格式一项"
        );
        assert_eq!(
            listing_of(Err("起不了引擎 /x：拒绝访问")).error,
            "起不了引擎 /x：拒绝访问"
        );
        assert_eq!(listing_of(Err("")).error, "预览不可用");
    }

    /// 筛选与封顶：不分大小写的子串；空白等于不筛；封顶 500，脚注与头行各按筛没筛说话
    #[test]
    fn filtering_caps_the_rows_and_explains_the_rest() {
        let entries: Vec<Entry> = (0..1200)
            .map(|number| entry(&format!("part-{number:04}.bin"), 10, false))
            .collect();
        let all = visible(&entries, "  ");
        assert_eq!((all.rows.len(), all.matching, all.hidden), (500, 1200, 700));
        assert_eq!(
            footnote(&all, "").as_deref(),
            Some("…仅显示前 500 条，共 1200 条（上面的筛选框找其余的）")
        );
        assert_eq!(header(&all, 1200, ""), "内容清单 · 1200 条");

        let fives = visible(&entries, "PART-005");
        assert_eq!(
            (fives.rows.len(), fives.matching, fives.hidden),
            (10, 10, 0)
        );
        assert_eq!(fives.rows[0].name, "part-0050.bin");
        assert_eq!(footnote(&fives, "part-005"), None);
        assert_eq!(
            header(&fives, 1200, " part-005 "),
            "内容清单 · 10 / 1200 条"
        );

        // 筛完还是装不下：脚注改说还有多少条符合
        let thousands = visible(&entries, "PART-0");
        assert_eq!(
            (thousands.rows.len(), thousands.matching, thousands.hidden),
            (500, 1000, 500)
        );
        assert_eq!(
            footnote(&thousands, "part-0").as_deref(),
            Some("…还有 500 条符合「part-0」")
        );

        let none = visible(&entries, "没有这个");
        assert!(none.rows.is_empty());
        assert_eq!(
            nothing_matches(" 没有这个 "),
            "没有名字里带「没有这个」的条目"
        );

        // 文件夹的名字带尾斜杠也筛得到路径本身
        assert!(matches("资料/", "资料"));
        assert!(!matches("a.txt", "A.T X"));
    }

    /// 校验的结论：通过带条目数；判定类失败报处数与明细；打都打不开照搬原因；引擎不在只说一句
    #[test]
    fn a_check_reads_the_verdict() {
        assert_eq!(
            check_of(Ok(&reply(
                0,
                Some(r#"{"format":"zip","tested_entries":3,"all_ok":true}"#),
                None
            ))),
            Check::Passed(3)
        );
        assert_eq!(
            check_of(Ok(&reply(
                1,
                Some(
                    r#"{"format":"zip","tested_entries":1,"failed_count":2,"failures":["CRC 校验失败: a.txt: 数据损坏（CRC 不符）","条目读取失败: 断了"]}"#
                ),
                None
            ))),
            Check::Failed {
                message: "2 处没通过".to_owned(),
                failures: vec![
                    "CRC 校验失败: a.txt: 数据损坏（CRC 不符）".to_owned(),
                    "条目读取失败: 断了".to_owned()
                ]
            }
        );
        assert_eq!(
            check_of(Ok(&reply(
                1,
                None,
                Some("无法识别的归档格式: /tmp/a.txt（支持 zip…）"),
            ))),
            Check::Failed {
                message: "无法识别的归档格式: /tmp/a.txt（支持 zip…）".to_owned(),
                failures: Vec::new()
            }
        );
        assert_eq!(
            check_of(Ok(&reply(1, None, None))),
            Check::Failed {
                message: "预览不可用".to_owned(),
                failures: Vec::new()
            }
        );
        assert_eq!(
            check_of(Err("起不了引擎 /x")),
            Check::Failed {
                message: "起不了引擎 /x".to_owned(),
                failures: Vec::new()
            }
        );
    }

    /// 明细只亮三条，其余的报个数；三条以内没有这一句
    #[test]
    fn failures_are_capped_at_three() {
        let failures: Vec<String> = (1..=5).map(|number| format!("坏了 {number}")).collect();
        assert_eq!(
            unshown_failures(&failures).as_deref(),
            Some("…另有 2 条没通过的明细")
        );
        assert_eq!(unshown_failures(&failures[..3]), None);
        assert!(unshown_failures(&[]).is_none());
    }

    /// 给引擎的参数：命令、归档；密码非空才带
    #[test]
    fn arguments_carry_the_password_only_when_given() {
        assert_eq!(
            arguments(LIST_COMMAND, "/tmp/a.zip", ""),
            vec!["list", "/tmp/a.zip"]
        );
        assert_eq!(
            arguments(TEST_COMMAND, "/tmp/a.zip", "pw 1"),
            vec!["test", "/tmp/a.zip", "--password", "pw 1"]
        );
    }
}
