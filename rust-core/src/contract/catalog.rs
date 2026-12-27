//! 命令目录（静态表）：由 gen_catalog.py 从 golden 帮助文本生成，勿手改。
//! 一条命令 = 路径 + 简述 + 详述 + Usage 行 + Flags 区的现成排版行。

/// 命令在帮助文本里需要的全部素材
pub struct CommandSpec {
    /// 命令路径（"compress" / "completion bash"）；根命令为空串
    pub path: &'static str,
    pub short: &'static str,
    /// 详述（cobra 的 Long）；None = 只有简述
    pub long: Option<&'static str>,
    /// Usage 行（含程序名与 " [flags]"）
    pub usage_line: &'static str,
    /// Flags 区的现成排版行（pflag 的对齐规则已固化在这里）
    pub flag_lines: &'static [&'static str],
}

/// 全部命令，按 cobra 的名称排序
pub static COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        path: r#""#,
        short: r#"zpack——压缩/解压专项 CLI（zip 并行架构 + tar/tar.gz；7z/rar 解压规划中）"#,
        long: None,
        usage_line: r#"zpack [command]"#,
        flag_lines: &[
            r#"  -h, --help      help for zpack"#,
            r#"      --quiet     静默模式（抑制过程日志）"#,
            r#"  -v, --version   version for zpack"#,
        ],
    },
    CommandSpec {
        path: r#"audio"#,
        short: r#"音频格式转换与压缩（mp3/m4a/flac/wav/ogg/opus 互转；码率/采样率/声道控制）"#,
        long: None,
        usage_line: r#"zpack audio <convert|compress|info> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for audio"#],
    },
    CommandSpec {
        path: r#"base64"#,
        short: r#"Base64 编码/解码（文本、文件或标准输入）"#,
        long: None,
        usage_line: r#"zpack base64 <encode|decode> [输入] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for base64"#],
    },
    CommandSpec {
        path: r#"bench"#,
        short: r#"本机压缩/解压性能基准（各格式速度 + 各级别比值）"#,
        long: None,
        usage_line: r#"zpack bench [--size MB] [--temp-dir 目录] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for bench"#],
    },
    CommandSpec {
        path: r#"burn"#,
        short: r#"刻录光盘（设备枚举 / 镜像或目录刻录，多区段默认）"#,
        long: Some(
            r#"光盘刻录：镜像文件原样写进光盘；目录与文件先做成光盘镜像再刻。

示例:
  zpack burn devices                           # 枚举刻录机与介质状态
  zpack burn 镜像.iso                          # 烧镜像，默认多区段可追加
  zpack burn 目录/ --close                     # 目录直刻并封盘（最大兼容）
  zpack burn a.txt b.txt 照片/ --volid PHOTOS  # 多个文件与文件夹一起刻，卷标自己起
  zpack burn 镜像.iso --device 1 --speed 8     # 第二台刻录机，8x
  zpack burn 目录/ --blank                     # 先擦除（RW 介质）再烧

模式: multi（缺省，区段可追加）/ mastered（单区段定稿，烧完封盘）；live（优盘式 UDF 包写入）暂不支持。
镜像文件（.iso / .img / .bin）只能单独刻录一个，不能与其他输入混排。
卷标只收 A-Z、0-9 和下划线；没给时取文件夹的名字。Windows 上暂不支持（要系统的 IMAPI2，还没接）。
stdout 恒为一条 JSON：{"is_success":true,"data":{"devices":[...]}} 或 {"is_success":true,"data":{"image":"...","size_bytes":N,"mode":"multi","close":false,"blank":false}}。"#,
        ),
        usage_line: r#"zpack burn devices | burn <镜像.iso|目录|文件...> [--device 0] [--speed 8] [--volid 卷标] [--mode multi|mastered] [--close] [--blank] [--no-eject] [--temp-dir 目录] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for burn"#],
    },
    CommandSpec {
        path: r#"completion"#,
        short: r#"Generate the autocompletion script for the specified shell"#,
        long: Some(
            r#"Generate the autocompletion script for zpack for the specified shell.
See each sub-command's help for details on how to use the generated script."#,
        ),
        usage_line: r#"zpack completion [command]"#,
        flag_lines: &[r#"  -h, --help   help for completion"#],
    },
    CommandSpec {
        path: r#"completion bash"#,
        short: r#"Generate the autocompletion script for bash"#,
        long: Some(
            r#"Generate the autocompletion script for the bash shell.

This script depends on the 'bash-completion' package.
If it is not installed already, you can install it via your OS's package manager.

To load completions in your current shell session:

	source <(zpack completion bash)

To load completions for every new session, execute once:

#### Linux:

	zpack completion bash > /etc/bash_completion.d/zpack

#### macOS:

	zpack completion bash > $(brew --prefix)/etc/bash_completion.d/zpack

You will need to start a new shell for this setup to take effect."#,
        ),
        usage_line: r#"zpack completion bash"#,
        flag_lines: &[
            r#"  -h, --help              help for bash"#,
            r#"      --no-descriptions   disable completion descriptions"#,
        ],
    },
    CommandSpec {
        path: r#"completion fish"#,
        short: r#"Generate the autocompletion script for fish"#,
        long: Some(
            r#"Generate the autocompletion script for the fish shell.

To load completions in your current shell session:

	zpack completion fish | source

To load completions for every new session, execute once:

	zpack completion fish > ~/.config/fish/completions/zpack.fish

You will need to start a new shell for this setup to take effect."#,
        ),
        usage_line: r#"zpack completion fish [flags]"#,
        flag_lines: &[
            r#"  -h, --help              help for fish"#,
            r#"      --no-descriptions   disable completion descriptions"#,
        ],
    },
    CommandSpec {
        path: r#"completion powershell"#,
        short: r#"Generate the autocompletion script for powershell"#,
        long: Some(
            r#"Generate the autocompletion script for powershell.

To load completions in your current shell session:

	zpack completion powershell | Out-String | Invoke-Expression

To load completions for every new session, add the output of the above command
to your powershell profile."#,
        ),
        usage_line: r#"zpack completion powershell [flags]"#,
        flag_lines: &[
            r#"  -h, --help              help for powershell"#,
            r#"      --no-descriptions   disable completion descriptions"#,
        ],
    },
    CommandSpec {
        path: r#"completion zsh"#,
        short: r#"Generate the autocompletion script for zsh"#,
        long: Some(
            r#"Generate the autocompletion script for the zsh shell.

If shell completion is not already enabled in your environment you will need
to enable it.  You can execute the following once:

	echo "autoload -U compinit; compinit" >> ~/.zshrc

To load completions in your current shell session:

	source <(zpack completion zsh)

To load completions for every new session, execute once:

#### Linux:

	zpack completion zsh > "${fpath[1]}/_zpack"

#### macOS:

	zpack completion zsh > $(brew --prefix)/share/zsh/site-functions/_zpack

You will need to start a new shell for this setup to take effect."#,
        ),
        usage_line: r#"zpack completion zsh [flags]"#,
        flag_lines: &[
            r#"  -h, --help              help for zsh"#,
            r#"      --no-descriptions   disable completion descriptions"#,
        ],
    },
    CommandSpec {
        path: r#"compress"#,
        short: r#"压缩为 zip / tar / tar.gz（zip 并行架构；tar 单流顺序写）"#,
        long: Some(
            r#"压缩目录或文件。写格式由 --output 扩展名决定：.zip（缺省）/ .tar / .tar.gz(.tgz) / .tar.xz / .tar.zst。

示例:
  zpack compress 目录/ --output out.zip           # 缺省 zip，level 6，条目级并行
  zpack compress 目录/ --output out.tar.gz        # tar.gz（>256KB 文件 128KB 分块并行）
  zpack compress a.txt b.txt --output 包.zip       # 多文件平铺进包根
  zpack compress 目录/ --output out.zip --password 秘密   # WinZip AES-256 加密
  zpack compress 大目录/ --output out.zip --volume-size dvd  # 4.7GB/卷 → out.zip.001/.002/...

stdout 恒为一条 JSON：{"is_success":true,"data":{"archive":"...","file_count":N,"size_bytes":N}}；失败 {"is_success":false,"error_info":"..."} + exit 1。"#,
        ),
        usage_line: r#"zpack compress <目录|文件...> [--output out.zip|out.tar|out.tar.gz] [--exclude 名称]... [--level 0-9] [--jobs N] [--volume-size 100MB|cd|dvd|bd50] [--password 值] [--password-table 文件] [--quiet] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for compress"#],
    },
    CommandSpec {
        path: r#"convert"#,
        short: r#"格式转换——读任意格式，写 zip/tar/tar.gz（缺省输出 .zip）"#,
        long: None,
        usage_line: r#"zpack convert <源归档> [输出路径] [--level N] [--jobs N] [--password 值] [--temp-dir 目录] [--quiet] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for convert"#],
    },
    CommandSpec {
        path: r#"crypto"#,
        short: r#"RSA 密钥生成 / 公钥加密 / 私钥解密（混合加密支持任意大小数据）"#,
        long: None,
        usage_line: r#"zpack crypto <genkey|encrypt|decrypt> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for crypto"#],
    },
    CommandSpec {
        path: r#"extract"#,
        short: r#"解压 zip/7z/rar/tar 系与单流压缩（智能解压、GBK 文件名修复、路径穿越防护、.001 分卷）"#,
        long: Some(
            r#"解压任意可读归档（26 种：zip/7z/rar/wim/cab/iso/tar 系/单流压缩/.001 分卷…），格式靠魔数识别不靠扩展名。

示例:
  zpack extract 归档.zip                    # 智能解压：单根直落 CWD，散包自动包一层目录
  zpack extract 归档.7z --output 目录/       # 指定目标目录
  zpack extract 加密.zip --password 值       # WinZip AES / ZipCrypto
  zpack extract 包.zip.001                  # 分卷首卷自动拼接

缺省跳过已存在（skipped 计数保护已改动文件），--force 覆盖；GBK 文件名自动修复；路径穿越/符号链接逃逸防护内置。
stdout 恒为一条 JSON：{"is_success":true,"data":{"output":"...","file_count":N,"size_bytes":N,"skipped":N}}；失败 {"is_success":false,"error_info":"..."} + exit 1。"#,
        ),
        usage_line: r#"zpack extract <归档 .zip|.7z|.rar|.tar*|.gz 等> [--output 目录] [--jobs N] [--force] [--password 值] [--temp-dir 目录] [--quiet] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for extract"#],
    },
    CommandSpec {
        path: r#"ffmpeg"#,
        short: r#"内置 ffmpeg CLI 全量直调（原版命令面；stdout 为 ffmpeg 原生输出）"#,
        long: None,
        usage_line: r#"zpack ffmpeg [原版任意参数...] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for ffmpeg"#],
    },
    CommandSpec {
        path: r#"hash"#,
        short: r#"文件哈希计算与校验（md5/sha1/sha224/sha256/sha384/sha512/crc32）"#,
        long: None,
        usage_line: r#"zpack hash <文件...> [--algorithm 算法] [--expect 值] [--output 清单] [--check 清单] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for hash"#],
    },
    CommandSpec {
        path: r#"help"#,
        short: r#"Help about any command"#,
        long: Some(
            r#"Help provides help for any command in the application.
Simply type zpack help [path to command] for full details."#,
        ),
        usage_line: r#"zpack help [command] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for help"#],
    },
    CommandSpec {
        path: r#"image"#,
        short: r#"图片格式转换与压缩（jpg/png/webp/bmp/tiff/gif 互转；纯 Go 零 cgo）"#,
        long: None,
        usage_line: r#"zpack image <convert|compress|info> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for image"#],
    },
    CommandSpec {
        path: r#"info"#,
        short: r#"归档元数据（格式/条目数/总大小/压缩比/加密状态）"#,
        long: None,
        usage_line: r#"zpack info <归档> [flags]"#,
        flag_lines: &[r#"  -h, --help   help for info"#],
    },
    CommandSpec {
        path: r#"json"#,
        short: r#"JSON 字段提取与信封判定（stdin 读入——零依赖消费 zpack 结果）"#,
        long: None,
        usage_line: r#"zpack json <get|ok> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for json"#],
    },
    CommandSpec {
        path: r#"list"#,
        short: r#"列出归档内容（名/尺寸/加密标记，不解压）"#,
        long: None,
        usage_line: r#"zpack list <归档> [flags]"#,
        flag_lines: &[r#"  -h, --help   help for list"#],
    },
    CommandSpec {
        path: r#"media"#,
        short: r#"媒体转换（尽量无损）与压缩（业界主流压缩决策层 + 进程内 libav 引擎）"#,
        long: None,
        usage_line: r#"zpack media <convert|compress> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for media"#],
    },
    CommandSpec {
        path: r#"office"#,
        short: r#"旧格式 Office 文档转换（doc/wps → docx）"#,
        long: None,
        usage_line: r#"zpack office <convert|detect> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for office"#],
    },
    CommandSpec {
        path: r#"pdf"#,
        short: r#"PDF 合并/提取页/页面尺寸/旋转/元信息（纯 Go——pdfcpu 引擎）"#,
        long: None,
        usage_line: r#"zpack pdf <merge|extract|resize|rotate-left|rotate-right|rotate-180|info> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for pdf"#],
    },
    CommandSpec {
        path: r#"skill"#,
        short: r#"输出/安装 Agent 技能文档（SKILL.md 内嵌于二进制，供消费端 agent 安装即学会）"#,
        long: None,
        usage_line: r#"zpack skill [--install [目录]] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for skill"#],
    },
    CommandSpec {
        path: r#"test"#,
        short: r#"验证归档完整性（逐条 CRC 校验，不写盘）"#,
        long: None,
        usage_line: r#"zpack test <归档> [flags]"#,
        flag_lines: &[r#"  -h, --help   help for test"#],
    },
];

/// Rust 阶段新增的扩展顶层命令（独立于 Go 历史 golden 目录，避免破坏 golden 帮助逐字节比对）
pub static EXTRA_COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        path: r#"ebook"#,
        short: r#"电子书与漫画格式互转（纯内置 txt/md/html/fb2/mobi/azw3/cbz/cbr ↔ epub/pdf）"#,
        long: None,
        usage_line: r#"zpack ebook <convert|detect> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for ebook"#],
    },
    CommandSpec {
        path: r#"font"#,
        short: r#"字体互转（TTF/OTF ↔ WOFF/WOFF2）、子集化+自动 CSS、网页分包与 TTC/OTC 拆包"#,
        long: None,
        usage_line: r#"zpack font <convert|subset|split|info> [参数] | font <输入> <输出> [flags]"#,
        flag_lines: &[r#"  -h, --help   help for font"#],
    },
    CommandSpec {
        path: r#"qr"#,
        short: r#"二维码离线生成、矩阵编码、多图多码解码与 A4 拼版打印 PDF（纯 Rust 零依赖）"#,
        long: None,
        usage_line: r#"zpack qr <encode|matrix|decode|sheet> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for qr"#],
    },
    CommandSpec {
        path: r#"rename"#,
        short: r#"批量文件重命名（前/后缀、查找替换、序号、文件/EXIF 日期、大小写、预览与撤销）"#,
        long: None,
        usage_line: r#"zpack rename <文件...> [规则旗标] [--dry-run] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for rename"#],
    },
    CommandSpec {
        path: r#"subtitle"#,
        short: r#"独立字幕与歌词互转（srt/ass/ssa/vtt/lrc/txt 互转、GBK 乱码修复与时间轴平移）"#,
        long: None,
        usage_line: r#"zpack subtitle <输入> <输出> [--offset-ms ±毫秒] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for subtitle"#],
    },
    CommandSpec {
        path: r#"suggest"#,
        short: r#"按选中文件/文件夹推荐可用操作（万能入口与系统右键菜单共享规则引擎）"#,
        long: Some(
            r#"根据选中文件/文件夹的类型、数量与文件头魔数，返回主推荐、更多工具与通用操作（含右键直跑 CLI 参数模板与桌面端 page_id）。

示例:
  zpack suggest demo.zip                       # 返回解压/浏览/哈希/加密等推荐动作
  zpack suggest a.pdf b.pdf                    # 返回 PDF 合并与批量操作建议
  zpack suggest --no-probe -- -odd.png         # 跳过磁盘探测并接收连字符开头路径"#,
        ),
        usage_line: r#"zpack suggest <路径...> [--no-probe] [flags]"#,
        flag_lines: &[
            r#"  -h, --help       help for suggest"#,
            r#"      --no-probe   仅按文件名与扩展名分类，不探测磁盘目录与文件头魔数"#,
        ],
    },
];

/// 在扩展命令表中按路径查找
pub fn find_extra(path: &str) -> Option<&'static CommandSpec> {
    EXTRA_COMMANDS.iter().find(|spec| spec.path == path)
}
