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
        short: r#"zpack——单文件零依赖压缩 / 文档 / 媒体 / 光盘全能工具箱（纯 Rust 核心，stdout 恒一条 JSON）"#,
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
        short: r#"音频格式互转、码率压缩、多轨拼接/混音、裁剪拆分、滤镜与标签编辑"#,
        long: Some(
            r#"音频处理（内置静态 FFmpeg/FFprobe 引擎，支持 .silk 语音解码）：
  convert   格式互转（mp3/m4a/aac/m4r/flac/wav/aiff/caf/ogg/opus/ac3/dts/wma/mp2/amr/wv；--bitrate / --sample-rate / --mono）
  compress  按码率压缩瘦身（缺省原始码率 50%，下限 32k；--bitrate / --mono / --output）
  merge     多段音频顺序拼接（--output <路径> [--gap <静音秒>]）
  mix       多轨音频混音叠加（--output <路径> [--duration longest|shortest|first]）
  clip      时间区间裁剪（--from <秒|HH:MM:SS> --to <秒|HH:MM:SS> [--output <路径>]）
  split     按份数或时长切分（--count <N> | --duration <秒> [--output-dir <目录>]）
  filter    音频滤镜（--volume-db / --loudnorm / --denoise / --reverse / --echo / --fade-in / --fade-out / --speed / --delay-ms）
  cover     写入音频内嵌封面图（audio cover <音频> <封面图> [--output <路径>]）
  metadata  编辑或清空标签（--strip-all | --title / --artist / --album / --year / --genre / --track / --comment）
  info      探测音频编码、时长、码率、采样率与声道数"#,
        ),
        usage_line: r#"zpack audio <convert|compress|merge|mix|clip|split|filter|cover|metadata|info> [参数] [flags]"#,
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
        short: r#"光盘镜像与刻录（设备容量探测 / 镜像或目录文件直刻 / 多区段续刻与擦写）"#,
        long: Some(
            r#"光盘镜像与刻录（macOS DiscRecording、Linux xorriso、Windows IMAPI2 原生直调，零外置依赖）：
镜像文件原样写进光盘；目录与多个文件在进程内做成 ISO9660 + Joliet + Rock Ridge（含 >4GiB 自动 UDF 桥接）镜像后直刻。

示例:
  zpack burn devices                                          # 枚举刻录机、介质状态与容量（total/used/free_bytes）
  zpack burn 镜像.iso                                         # 烧录现成镜像，默认多区段可追加
  zpack burn 目录/ --close                                    # 目录直刻并封盘定稿（最大跨系统兼容）
  zpack burn a.txt b.txt 照片/ --volid PHOTOS                 # 多文件与文件夹一起刻，自定义卷标
  zpack burn 追加文件.pdf --on-conflict rename                # 多区段续刻遇同名文件自动改名（rename|skip|overwrite|fail）
  zpack burn 目录/ --blank                                    # 可擦写盘（CD-RW/DVD-RW/DVD+RW/DVD-RAM/BD-RE）整盘擦除释放空间后再烧
  zpack burn 镜像.iso --device 1 --speed 8 --no-eject         # 指定第 2 台刻录机、8x 倍速、烧完不弹盘

模式: multi（缺省，多区段可追加，跨 Windows/macOS/麒麟 Linux 通用）/ mastered（单区段定稿并封盘）。
注意: Windows 资源管理器「类似于 U 盘」（Live UDF 实时文件系统）格式化的光盘不支持跨系统多区段追加；若为可擦写介质可加 --blank 整盘重刻。
镜像文件（.iso / .img / .bin）只能单独刻录一个，不能与普通文件混排；卷标只收 A-Z、0-9 和下划线（最长 30 字符）。
stdout 恒为一条 JSON：{"is_success":true,"data":{"devices":[...]}} 或 {"is_success":true,"data":{"image":"...","size_bytes":N,"mode":"multi","close":false,"blank":false}}。"#,
        ),
        usage_line: r#"zpack burn devices | burn <镜像.iso|目录|文件...> [--device 0] [--speed 8] [--volid 卷标] [--mode multi|mastered] [--on-conflict rename|skip|overwrite|fail] [--close] [--blank] [--no-eject] [--temp-dir 目录] [flags]"#,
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
        short: r#"打包压缩为 zip / 7z / tar / tar.gz / tar.xz / tar.bz2 / tar.zst（支持并行、加密与分卷）"#,
        long: Some(
            r#"压缩目录或文件。写格式由 --output 扩展名决定：.zip（缺省）/ .7z（官方 7-Zip C++ 静态直调）/ .tar / .tar.gz(.tgz) / .tar.xz(.txz) / .tar.bz2(.tbz2) / .tar.zst(.tzst)。

示例:
  zpack compress 目录/ --output out.zip                  # 缺省 zip，level 6，条目与大文件分块并行
  zpack compress 目录/ --output out.7z --password 秘密   # 7z 固实压缩 + AES-256（连文件名一并加密）
  zpack compress 目录/ --output out.tar.zst              # tar.zst 多线程高压缩比打包
  zpack compress a.txt b.txt --output 包.zip             # 多文件平铺进包根
  zpack compress 目录/ --output out.zip --password 秘密  # WinZip AES-256 加密（或 --password-table 逐文件密码）
  zpack compress 大目录/ --output out.zip --volume-size dvd  # 4.7GB/卷 → out.zip.001/.002/...

stdout 恒为一条 JSON：{"is_success":true,"data":{"archive":"...","file_count":N,"size_bytes":N}}；失败 {"is_success":false,"error_info":"..."} + exit 1。"#,
        ),
        usage_line: r#"zpack compress <目录|文件...> [--output out.zip|out.7z|out.tar.gz|...] [--exclude 名称]... [--level 0-9] [--jobs 1-64] [--volume-size 100MB|cd|dvd|bd50] [--password 值] [--password-table 文件] [--comment 文本|@文件] [--temp-dir 目录] [--quiet] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for compress"#],
    },
    CommandSpec {
        path: r#"convert"#,
        short: r#"归档格式互转——读任意受支持归档，写 zip / 7z / tar 系（缺省输出 .zip）"#,
        long: Some(
            r#"归档格式互转：读取任意受支持归档（rar/7z/zip/tar 系/wim/cab/iso 等），重新打包为 .zip（缺省）/ .7z / .tar / .tar.gz / .tar.xz / .tar.bz2 / .tar.zst。"#,
        ),
        usage_line: r#"zpack convert <源归档> [输出路径] [--level 0-9] [--jobs 1-64] [--password 值] [--temp-dir 目录] [--quiet] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for convert"#],
    },
    CommandSpec {
        path: r#"crypto"#,
        short: r#"RSA 密钥生成 / 公钥加解密 / 随机密码与 UUID 生成"#,
        long: Some(
            r#"密码学与随机生成工具：
  genkey    生成 RSA 密钥对（[--bits 2048|3072|4096] [--output 前缀]）
  encrypt   公钥加密（混合 RSA-OAEP + AES-256-GCM 支持任意大小数据；[--key/--key-file] [--file] [--output]）
  decrypt   私钥解密（[--key/--key-file] [--file] [--output]）
  password  生成高强度随机密码（[--length 4-128] [--count 1-100] [--lower/--upper/--digit/--symbol true|false] [--charset 字符集]）
  uuid      批量生成 UUID v4（[--count 1-100] [--upper] [--no-dash]）"#,
        ),
        usage_line: r#"zpack crypto <genkey|encrypt|decrypt|password|uuid> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for crypto"#],
    },
    CommandSpec {
        path: r#"ebook"#,
        short: r#"电子书与漫画格式互转（纯内置 txt/md/html/fb2/mobi/azw3/cbz/cbr ↔ epub/pdf）"#,
        long: Some(
            r#"免 Calibre 纯 Rust 电子书与漫画格式互转：
  detect   探测内置纯 Rust 引擎与本机可选 Calibre（ebook-convert）状态
  convert  电子书与漫画互转（内置读 epub/mobi/azw/azw3/fb2/fbz/cbz/cbr/cb7/cbt/txt/md/html，自动识别 UTF-8/UTF-16/GBK；内置写 epub/fb2/cbz/pdf/txt/md/html；[--title 书名] [--author 作者]）"#,
        ),
        usage_line: r#"zpack ebook <convert|detect> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for ebook"#],
    },
    CommandSpec {
        path: r#"extract"#,
        short: r#"解压 zip/7z/rar/tar 系/wim/cab/iso 等 26 种格式（魔数识别、智能落盘、GBK 修复、.001 分卷）"#,
        long: Some(
            r#"解压任意可读归档（26 种：zip/7z/rar/wim/cab/iso/ar/asar/tar 系/单流压缩/.001 分卷…），格式靠魔数识别不靠扩展名。

示例:
  zpack extract 归档.zip                          # 智能解压：单根直落 CWD，散包自动包一层目录
  zpack extract 归档.7z --output 目录/            # 指定目标目录
  zpack extract 加密.7z --password 值             # 解密 zip(AES/ZipCrypto) / 7z(含加密头) / rar
  zpack extract 混合加密.zip --password-table 表  # 按 glob=密码 映射表逐条目解密
  zpack extract 包.zip.001                        # 分卷首卷自动拼接还原或直解

缺省跳过已存在（skipped 计数保护已改动文件），--force 覆盖；解压失败自动清理本轮新建空目录；GBK 文件名自动修复；路径穿越/符号链接逃逸防护内置。
stdout 恒为一条 JSON：{"is_success":true,"data":{"output":"...","file_count":N,"size_bytes":N,"skipped":N}}；失败 {"is_success":false,"error_info":"..."} + exit 1。"#,
        ),
        usage_line: r#"zpack extract <归档 .zip|.7z|.rar|.tar*|.gz 等> [--output 目录] [--jobs N] [--force] [--password 值] [--password-table 文件] [--temp-dir 目录] [--quiet] [flags]"#,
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
        path: r#"font"#,
        short: r#"字体互转（TTF/OTF ↔ WOFF/WOFF2）、子集化+自动 CSS、网页分包与 TTC/OTC 拆包"#,
        long: Some(
            r#"纯 Rust 字体全向互转、子集化、Web 按需分包与合集拆包：
  info     探测字体家族、字重/可变轴、轮廓类型、字符与字形数（.ttc/.otc 同时列出 faces[]）
  convert  全向无损互转（TTF/OTF ↔ WOFF/WOFF2，支持可变字体与 --face 选单字重、--quality 0-11）
  unpack   拆包 .ttc / .otc 字体合集到目录
  subset   基于 skera 的纯 Rust 子集化（--text / --text-file / --preset / --unicode，可选 --css 自动生成 @font-face）
  split    对齐 cn-font-split 的 Web 字体按需分包（--chunk-size-kb 70，自动生成多包 WOFF2 与 unicode-range CSS）"#,
        ),
        usage_line: r#"zpack font <info|convert|unpack|subset|split> [参数] | font <输入> <输出> [flags]"#,
        flag_lines: &[r#"  -h, --help   help for font"#],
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
        short: r#"图片互转/压缩/缩放/裁切/水印/拼接、HEIC/SVG/ICNS/PSD、实况照片、内置 PP-OCRv5 识字与打码"#,
        long: Some(
            r#"图片全能处理、双向实况照片、单文件内嵌 PP-OCRv5 离线识字与隐私打码：
  new             生成空白/纯色画布（像素 WxH、物理 mm/cm/in + --ppi 或纸型 a4/letter）
  convert         格式互转（读写 jpg/png/webp/avif/heic/bmp/tiff/gif/apng/ico/icns/qoi/tga/pcx；读 svg/psd/jxl/exr/exe 图标；svg 直出矢量 pdf；支持 --target-size 单步定容）
  compress        按目标体积或画质压缩（--target-size + --priority size-first|size-only|quality-first|quality-only，或 --quality）
  resize          像素/百分比/适配框或打印毫米级物理尺寸缩放（--width/--height/--percent/--max/--size/--mm-w 等）
  rotate-left | rotate-right | rotate-180 | mirror | flip
                  几何旋转与翻转（自动归一化 EXIF 观看方向）
  crop            像素区域裁切（--x --y --width --height）
  watermark       叠加图片或文字水印（--image | --text，支持九宫格/平铺/透明度/缩放）
  filter          调色与滤镜（灰度/复古/反相/亮度/对比度/饱和度/色相/高斯模糊/锐化）
  merge           多图纵/横向拼长图（--direction vertical|horizontal [--width|--height] [--gap]）
  livephoto       提取苹果配对 Live Photo 或安卓单文件 Motion Photo 静态图与视频（[--detect-only]）
  livephoto-make  由视频合成实况照片（--format android|apple|both [--cover] [--time]）
  ocr-detect      探测内置 PP-OCRv5 与系统原生 OCR 引擎可用性
  ocr             离线文字识别与敏感词自动打码（默认内置纯 Rust PP-OCRv5；[--engine auto|builtin|system] [--redact ...]）
  redact          精准坐标隐私打码（--box x,y,w,h[:mosaic|blur|solid[:强度|#HEX|auto]]）
  info            探测图片格式、宽高、色彩模型、EXIF 方向与实况照片配对状态"#,
        ),
        usage_line: r#"zpack image <new|convert|compress|resize|rotate-left|rotate-right|rotate-180|mirror|flip|crop|watermark|filter|merge|livephoto|livephoto-make|ocr-detect|ocr|redact|info> [参数] [flags]"#,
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
        short: r#"视频互转/压缩/剪辑/合并/混流/旋转/去水印/字幕/滤镜/GIF/截帧/m3u8 离线合并"#,
        long: Some(
            r#"视频处理与离线流媒体合并（内置静态 FFmpeg/FFprobe + 压缩决策引擎，显卡硬编失败自动回退软编）：
  info          探测容器/编码/分辨率/码率/旋转，并给出确定性压缩建议 suggestions[]
  hwaccel       探测本机可用显卡硬件编码器（VideoToolbox / NVENC / QSV / AMF / MediaFoundation）
  convert       尽量无损三级瀑布转换（remux 零损直拷 → 仅转音轨 → 重编码；支持 --screen / --codec / --crf / --preset / --hwaccel）
  hls           纯本地离线 .m3u8 分片合并（自动修复缓存路径与本地 AES-128 密钥，默认无损直拷）
  compress      按目标体积公式或平台预设压缩（缺省 50%，达标自动直拷；--target-size / --preset / --two-pass）
  clip          帧精确左闭右开 [from, to) 剪辑（--from --to 或 --frame-from --frame-to [--copy]）
  split         按份数、时长或体积切分视频（--count | --duration | --size）
  merge         多段视频按基准画幅与帧率无缝拼接（--output [--reference]）
  mux / demux   音视频混流（静音 mute / 替换音轨 replace / 混入背景音乐 bgm）与音视字幕轨道分离
  rotate-left | rotate-right | rotate-180 | mirror | flip | bake
                旋转默认零损写显示矩阵（--bake 物理重编），bake 将旋转/SAR/HDR/VFR 烤入像素
  crop / delogo / watermark
                画面裁切、区域去台标/高斯模糊遮盖（支持时间段）与图片水印叠加
  subtitle / subtitle-convert
                软字幕封装/硬字幕烧录/内封字幕提取，以及独立字幕文件互转
  filter / metadata / gif
                防抖/补黑边比例/倒放/去隔行/降噪/淡入淡出/调色、元数据清洗编辑与调色板高质量动图 GIF 导出
  screenshot / speed / cover / insert-frame / preset
                单帧或批量截帧、保音调变速、写入内嵌封面、首尾/定点插静帧与查看平台预设档位"#,
        ),
        usage_line: r#"zpack media <info|hwaccel|convert|hls|compress|clip|split|merge|mux|demux|rotate-left|rotate-right|rotate-180|mirror|flip|bake|crop|delogo|watermark|subtitle|filter|metadata|gif|screenshot|speed|cover|insert-frame|preset> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for media"#],
    },
    CommandSpec {
        path: r#"office"#,
        short: r#"Office 文档互转/转 PDF/宏清理/表格互转/文本与原图提取/OFD 发票转矢量 PDF"#,
        long: Some(
            r#"Office 办公文档、表格、内嵌原图与 OFD 电子发票全链路处理：
  detect         探测本机可用转换引擎（内置纯 Rust 引擎 / Microsoft Office / WPS / LibreOffice）
  convert        旧版与带宏模板转现代标准格式（doc/wps/docm/dotx → docx；xls/et/xlsm/xltx → xlsx；ppt/dps/pptm/ppsx → pptx）
  to-pdf         导出 PDF（.ofd 走内置纯 Rust 矢量与印章引擎零外部依赖；其余按 --engine-priority 调度本机套件）
  clean          纯 Rust 剥离 OOXML 文档中的 VBA 宏脚本与外部关系，产出安全纯净文档
  sheet          纯 Rust 表格互转（xlsx/xls/et/ods/csv/tsv/json/md/html）及从 Word/HTML 抽取表格
  extract        纯 Rust 提取 Word / PPT / Excel / ODF 的结构化 Markdown / TXT / HTML
  extract-image  无损提取 PDF / 新旧版 Office / ODF / OFD 内嵌原图（支持最小体积过滤与 SHA-256 去重）
  ofd            中国电子发票/公文 .ofd 纯 Rust 转矢量 PDF（保留印章与可复制文本）或提取纯文本"#,
        ),
        usage_line: r#"zpack office <detect|convert|to-pdf|clean|sheet|extract|extract-image|ofd> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for office"#],
    },
    CommandSpec {
        path: r#"pdf"#,
        short: r#"PDF 合并/拆分/抽页/重排/尺寸统一/旋转镜像/压缩/加解密/原图提取/PP-OCRv5 提文字"#,
        long: Some(
            r#"PDF 页面编辑、加解密、原图无损提取与扫描件内置 PP-OCRv5 离线提文字（纯 Rust 零外置依赖）：
  merge          多份 PDF 按序合并为一份
  extract        按页码规格（如 1-3,5,8-）提取页面
  split          按每份固定页数（--every，缺省 1）拆分为多份 PDF
  reorder        按指定页序（如 3,1,2）重排或删减页面
  resize         扫描件/图片页尺寸统一（如 --size a4；文字页默认保护并指名页码，--force 放行）
  rotate-left | rotate-right | rotate-180 | mirror
                 页面零损旋转（/Rotate 增量叠加）与观看态水平镜像
  from-images    多张图片排版合成 PDF（--size auto|a4|a4l|letter [--margin mm] [--quality]）
  extract-image  无损提取内嵌原图（JPEG/JP2 原字节直出，透明通道自动合成 PNG，支持去重与体积过滤）
  compress       重压缩内嵌大图与流对象瘦身（[--quality 1-100] [--no-reencode]）
  encrypt / decrypt
                 设置阅读/权限密码（--user-password [--owner-password]）与输入密码解除加密（--password）
  to-text        提取文本（文字页直提；加 --ocr 对扫描图片页默认启用内置 PP-OCRv5 离线识字）
  info           探测页数、物理/点尺寸、旋转与文字页判定（--all-pages 输出逐页明细与图片页像素尺寸）"#,
        ),
        usage_line: r#"zpack pdf <merge|extract|split|reorder|resize|rotate-left|rotate-right|rotate-180|mirror|from-images|extract-image|compress|encrypt|decrypt|to-text|info> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for pdf"#],
    },
    CommandSpec {
        path: r#"qr"#,
        short: r#"二维码离线生成、矩阵编码、多图多码解码与 A4 拼版打印 PDF"#,
        long: Some(
            r#"纯 Rust 零依赖离线二维码生成、矩阵导出、批量多码识别与 A4 拼版打印：
  encode  生成二维码（输出 .png/.svg/.pdf/.jpg/.webp；支持 --ec L|M|Q|H、--version 1-40、--fg/--bg、--dot square|rounded|dots|diamond）
  matrix  输出二维码布尔矩阵与版本/容错 JSON（支持 --batch 批量文本）
  decode  离线识别单张或多张图片中的全部二维码（返回文本、版本与四角像素坐标）
  sheet   将多张二维码图片排版为 A4 矢量拼版打印 PDF（--cols / --rows / --cut-lines / --fit-page）"#,
        ),
        usage_line: r#"zpack qr <encode|matrix|decode|sheet> [参数] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for qr"#],
    },
    CommandSpec {
        path: r#"rename"#,
        short: r#"批量文件重命名（前/后缀、查找替换、序号、文件/EXIF 日期、大小写、预览与撤销）"#,
        long: Some(
            r#"批量文件重命名（支持规则叠加、冲突预检、--dry-run 预览与一键撤销）：
支持 --find / --replace [--regex]、--prefix / --suffix、--case <lower|upper|title>、--ext <扩展名>、
--number <prefix|suffix|replace> [--number-start 1] [--number-width 3]、
--date <prefix|suffix> [--exif-date] [--date-format YYYYMMDD|YYYY-MM-DD|YYYY_MM_DD]，
以及 --undo-pair "<原路径>=><现路径>" 逆序回滚。"#,
        ),
        usage_line: r#"zpack rename <文件...> [规则旗标] [--dry-run] | rename --undo-pair "<原路径>=><现路径>"... [flags]"#,
        flag_lines: &[r#"  -h, --help   help for rename"#],
    },
    CommandSpec {
        path: r#"skill"#,
        short: r#"输出/安装 Agent 技能文档（SKILL.md 内嵌于二进制，供消费端 agent 安装即学会）"#,
        long: None,
        usage_line: r#"zpack skill [--install [目录]] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for skill"#],
    },
    CommandSpec {
        path: r#"subtitle"#,
        short: r#"独立字幕与歌词互转（srt/ass/ssa/vtt/lrc/txt 互转、GBK 乱码修复与时间轴平移）"#,
        long: Some(
            r#"独立字幕与歌词互转（纯 Rust 实现：srt / ass / ssa / vtt / lrc ↔ srt / ass / vtt / lrc / txt，自动识别修复 UTF-8 / UTF-16 / GBK 编码并支持 --offset-ms 时间轴整体平移）"#,
        ),
        usage_line: r#"zpack subtitle <输入.srt|ass|ssa|vtt|lrc> <输出.srt|ass|vtt|lrc|txt> [--offset-ms ±毫秒] [flags]"#,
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
    CommandSpec {
        path: r#"test"#,
        short: r#"验证归档完整性（逐条校验 CRC/认证码，支持 --password 验加密包，不写盘）"#,
        long: None,
        usage_line: r#"zpack test <归档> [--password 值] [flags]"#,
        flag_lines: &[r#"  -h, --help   help for test"#],
    },
];
