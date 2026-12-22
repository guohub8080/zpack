# zpack CLI 输出契约与命令规格

> 从根 `AGENTS.md` 无损拆出；改动 CLI 命令面、输出字段或错误文案前必读。

## 输出契约（所有命令无例外）

### 核心原则

- **stdout 有且只有一个最终输出**（`internal/stdout` 输出管线约束层的 print 函数输出后立即 `os.Exit`，编码先进内存、失败路径 stdout 零字节——绝不半截 JSON）：调用方读完 stdout 即得到完整结果，无需解析多次。
- **print 即 exit，外层 defer 不运行**：任何清理（临时目录/半成品）必须在闭包内 defer（闭包 return 时执行）或 print 前显式调用——convert 的临时目录曾在成功路径静默泄漏即此因（2026-11-04 修复，清理行为已入验收）。
- **子命令 `--help`/`-h` 恒可用**：DisableFlagParsing 会吞掉 cobra 的自动 help，全部命令 Run 统一经 `helpAwareRun` 守卫（2026-11-04 修复——此前 `zpack compress --help` 报参数错误，agent 嗅探在此断裂）；主力命令带 Long 示例（compress/extract）。
- **stderr 是过程日志**（进度/警告/跳过明细），可被整体忽略（`2>/dev/null`），不影响结果判断。
- **退出码**：成功 `0` / 失败 `1`（无中间状态）。
- **is_success 与退出码的关系恒定**：exit 0 ⇔ `is_success:true`——刻意的双通道冗余（管道会吃掉 `$?`、stdout 是唯一穿越进程边界的信道）。**唯一例外**：判定类命令（test/hash --expect）「操作完成但结论为否」时，JSON 永远带完整判定字段（`is_success:false`/`is_match:false` + 实算值），退出码跟随结论；消费方规则——脚本可用退出码，但**管道/存档/GUI 场景只信 JSON 字段**。
- 数值参数严格校验（非法/越界 → error JSON + exit 1）；未知 flag 静默忽略；旗标一律长形态 `--word`；路径完整支持空格/中文（argv 直传，禁止拼 shell 字符串）。
- 平台不支持的功能分支必须 `ErrorPrint`「暂不支持 <平台>：<原因>」+ exit 1，禁止静默失败。

### stdout 输出格式（逐命令）

> **信封协议（2026-11-05 定案）**：所有命令统一 `{"is_success":true,"data":{...}}` / `{"is_success":false,"error_info":"..."}`；
> 判定类失败（test/hash --expect）= `{"is_success":false,"data":{判定字段}}`。下表「成功输出」列均为 **data 载荷**（读时自动包一层 data）。

| 命令 | 成功输出（exit 0） | 失败输出（exit 1） |
|---|---|---|
| `compress` | `{"is_success":true,"archive":"<绝对路径>","file_count":N,"size_bytes":N}` | `{"error_info":"人类可读原因"}` |
| `extract` | `{"is_success":true,"output":"<绝对路径>","file_count":N,"size_bytes":N,"skipped":N}` | `{"error_info":"人类可读原因"}` |
| `base64 encode`（无 --output） | 纯文本：Base64 编码字符串 | `{"error_info":"..."}` |
| `base64 encode`（有 --output） | `{"is_success":true,"output":"<路径>","size_bytes":N}` | 同上 |
| `base64 decode`（无 --output） | 原始解码字节（二进制安全，直接写 stdout） | 同上 |
| `base64 decode`（有 --output） | `{"is_success":true,"output":"<路径>","size_bytes":N}` | 同上 |
| `crypto genkey`（无 --output） | `{"is_success":true,"bits":2048,"public_key":"-----BEGIN...","private_key":"-----BEGIN...","public_b64":"...","private_b64":"..."}` | 同上 |
| `crypto genkey --output <前缀>` | `{"is_success":true,"bits":2048,"public_key":"<公钥路径>","private_key":"<私钥路径>"}` | 同上 |
| `crypto encrypt`（无 --output） | 纯文本：Base64 编码密文 | 同上 |
| `crypto encrypt --output <路径>` | `{"is_success":true,"output":"<路径>","size_bytes":N}`（**Rust 起**（2026-12-10）：`--output` 与 `--file` / `--key-file` 是同一个文件时拒绝——数据是先整个读进内存再往输出写的，同路径的话源文件就被盖掉了；文案「输出文件不能是输入文件本身: <路径>——写出去会把它盖掉，换一个输出路径」，按规范化后的真实路径比） | 同上 |
| `crypto decrypt`（无 --output） | 解码后原始内容（二进制安全） | 同上 |
| `crypto decrypt --output <路径>` | `{"is_success":true,"output":"<路径>","size_bytes":N}`（同上，拒绝覆盖输入或密钥文件） | 同上 |
| `crypto password [--length 4-128] [--count 1-100] [--lower/--upper/--digit/--symbol true\|false]… [--charset <字符集>]` | 纯文本：每行一个密码（count>1 逐行）。四个字符类缺省全开，启用的类各保底 1 字符再随机填充；`--charset` 追加自定义字符集（2026-11-23 GUI 随机生成页「自定义」分组的引擎面）——同样保底 1 字符、按 rune 取可含非 ASCII；四类全关且无 `--charset` 报错 | 同上 |
| `crypto uuid [--count 1-100] [--upper] [--no-dash]` | 纯文本：每行一个 UUID v4 | 同上 |
| `list <归档>` | `{"format":"zip","entry_count":N,"file_count":N,...,"entries":[{"name":"...","size":N,...}]}`（单文件压缩流与 uuencode / xxencode 没有内容清单：`gzip 格式是单个文件的压缩流，没有内容清单——可以直接解压或校验`——2026-12-11 起不再说「暂不支持列出」，这两种编码流也不再打 Go 的 `format(15/16)`） | `{"error_info":"..."}` |
| `test <归档> [--password 值]` | `{"is_success":true,"data":{"format":"zip","tested_entries":N,"all_ok":true}}` 或 exit 1：`{"is_success":false,"data":{"format":"zip","tested_entries":N,"failed_count":N,"failures":["..."]}}`（**加密条目不再静默跳过**（2026-12-08 修复：此前跳过仍报 all_ok，加密归档数据损坏也显示通过）——无密码遇加密条目 = 判定失败，failures 给「加密条目未校验（WinZip AES-256／ZipCrypto，需要 --password）: a.txt, b.txt 等 N 个」；`--password` 给对则解密后逐条验 CRC/认证码；`tested_entries` 只计真正校验通过的文件；**单文件压缩流也校验（2026-12-11）**——gzip / bzip2 / xz / zstd / lz4 / lzip / .Z / brotli 整条流读到尾，通过 = `tested_entries:1`，截断 / 校验和不符是判定失败（此前与 Go 一样报「暂不支持列出」）；**压缩壳在能解出一个头块之前就坏了**（下载断在开头这一类）同样是判定失败带回，不再误报成「暂不支持列出 gzip 格式内容」；uuencode / xxencode 明说「暂不支持校验 … 格式（可以直接解压）」） | `{"error_info":"..."}` |
| `info <归档>` | `{"format":"zip","entry_count":N,"file_count":N,"dir_count":N,"total_uncompressed":N,"archive_size":N,"compression_ratio":N,"encrypted":bool}`（单文件流同 `list` 那句：没有内容清单） | `{"error_info":"..."}` |
| `hash <文件...> [--algorithm 算法]` | `{"is_success":true,"algorithm":"sha256","files":[{"path":"<绝对路径>","size_bytes":N,"hash":"<hex>"}]}` | `{"error_info":"..."}` |
| `hash <文件> --expect <hex>`（匹配） | `{"is_success":true,"is_match":true,"algorithm":"...","path":"...","size_bytes":N,"hash":"...","expected":"..."}` | 同上 |
| `hash <文件> --expect <hex>`（不匹配） | exit 1：`{"is_success":false,"is_match":false,...,"hash":"<实算>","expected":"<期望>"}` | — |
| `hash <文件...> --output <清单>` | `{"is_success":true,"output":"<绝对路径>","algorithm":"...","file_count":N}`（shasum 文本格式，`shasum -c` 可验） | `{"error_info":"..."}` |
| `hash --check <清单>` | `{"is_success":true,"checked":N,"matched":N,"mismatched":[],"missing":[]}`；任一不匹配/缺失 → exit 1 同构 JSON（`mismatched`/`missing` 非空） | `{"error_info":"..."}` |
| `skill` | 纯文本：SKILL.md 全文（go:embed 内嵌，与二进制版本永不漂移） | `{"error_info":"..."}` |
| `media convert <输入> <输出>` | `{"is_success":true,"mode":"remux\|audio-only\|full\|audio-only-output","input":"...","output":"...","video":{"action":"copy\|encode\|none","codec":"...","bitrate":N},"audio":{...},"size_bytes":N,"original_size_bytes":N,"ratio":N}`；`--preset` 配 `--codec` 时换码生效（**Rust 起，引擎小修三**：此前换码旗标在预设路径上被静默忽略；与容器不兼容照报错） | `{"error_info":"..."}` |
| `media compress <输入> [--target-size]` | 同上（mode 恒 full）+ `"target_bytes":N`；缺省目标=原始 50%；低于压缩下限（原始10%+音频）报错；**Rust 起（2026-12-10，引擎小修三）**：源不比目标大、又没点名 `--screen` / `--codec` → 直拷贝（mode 为 remux）+ `"already_fit":true`——与预设压缩同一个口径（此前只有预设路径这么判，裸 `--target-size` 照公式重编，一部小片子选 25MB 会被「压」大一倍）；点了名要缩放 / 换码才重编，视频码率封顶在源码率 | 同上 |
| `image new <输出> <尺寸> [--color] [--ppi]` | `{"is_success":true,"width":N,"height":N,"target_format":"png","size_bytes":N,...}`（**空白占位图**：缺省全透明；`--color` 色名/#RRGGBB[AA]；尺寸三形态=`800x600` 像素 / `55x90mm|cm|in`+`--ppi`（缺省 300）/ 纸型 `a4|a4l|letter…`（尾缀 L/P 方向，pt→ppi 换算）；全格式 jpg/png/webp/bmp/tiff/gif；**透明按编码器真实 alpha 能力**：png/webp/tiff 保真（webp 透明像素级验证过），jpg/bmp/gif 会丢 → 明确报错引导；无扩展名缺省 .png；**尺寸有上限**（2026-12-10）：每边最多 65535 像素、总计最多 5 亿像素（`image resize` / `image merge` 同一个上限）——超了报「尺寸超出上限（W×H）：每边最多 65535 像素、总计最多 5 亿像素」、不留产物，`inf` 这类非有限数在解析处就拒（「尺寸需正数」）；此前没有上限，见「引擎小修二」；纯 Go） | `{"error_info":"..."}` |
| `image compress <输入> [--target-size 100KB] [--priority size\|quality] [--output]` | 同 compress + `"strategy":"size-first","quality":90,"scale_percent":68,"target_bytes":N`（**双优先级**（2026-11-08 用户定案）：`size`（缺省）=质量钉 90 视觉无损档、二分缩放到刚好装下（5000×6000 类巨图主因是像素多）；`quality`=保像素优先（全尺寸降质至 q50 下限，不够再缩+回拉）；仅 jpg——webp=纯 Go 无损 VP8L 质量无效，png/bmp/tiff/gif 无损；源已达标 → 直拷贝 + `"already_fit":true`；缩至 5%+q1 仍超 → 报错引导；与 `--quality` 互斥） | `{"error_info":"..."}` |
| `image info <输入>` | `{"input":"<绝对路径>","format":"jpeg","width":N,"height":N,"size_bytes":N,"color_model":"ycbcr","orientation":6,"display_width":N,"display_height":N}`（orientation/display 仅 EXIF≠1 时出现）。HEIC / AVIF 看容器头：`{"input":"…","format":"heic","width":24,"height":16,"size_bytes":N,"color_model":"hevc","orientation":8,"display_width":16,"display_height":24,"is_livephoto":false}`——宽高是存储尺寸，方向取主条目的 `irot`、折成 EXIF Orientation（orientation/display 仅 irot≠0 时出现）；`is_livephoto` 恒出，找到配对视频时另带 `"video_path":"…"`；不是有效的文件报「无法读取 heic 图片：不是有效的 heic 文件，或文件已损坏」（**Rust 起**：Go 不看容器就报成功，没有尺寸，还带着「像素解码需完整版」的 note） | `{"error_info":"..."}` |
| `image rotate-left\|rotate-right\|rotate-180\|mirror\|flip <输入> <输出>` | `{"is_success":true,"input":"...","output":"...","source_format":"png","target_format":"png","width":N,"height":N,"size_bytes":N,...}`（纯像素重排无损，ffmpeg 像素级交叉验证） | `{"error_info":"..."}` |
| `json get <字段路径>` / `json ok` | stdin 读 JSON：get=值裸打印（stdout 纯文本；复合值紧凑 JSON；路径=点分段+数组下标）；ok=is_success → exit 0/1。**零依赖消费层——调用范式全面替代 python3 -c/jq**（2026-11-08 用户定案：单二进制闭环） | 非法 JSON/字段不存在/缺路径 → `{"error_info":"..."}` |
| `office convert <输入> <输出> [--try-msoffice\|--try-wps\|--try-libreoffice]` | `{"is_success":true,"source_format":"xls(et)","target_format":"xlsx","engine":"...","size_bytes":N}`（**全格式矩阵**：doc/wps→docx、xls/et→xlsx、ppt/dps→pptx——WPS 现代文件与 MS 旧格式同构（.wps/.et/.dps 魔数识别后按对应 MS 格式解析，source_format 报 `core(alias)`）；**族匹配强制**（doc 族只出 docx——跨族拒绝，office_oxide 会尽力转出错误产物故前置校验）；内置=office_oxide（Rust C ABI 静态链，MIT/Apache-2.0，cgo 层纯构建报需完整版）；--try-\* 外部引擎层纯 Go：`--try-msoffice`=Win COM 按类型分派（Word.Application/Excel.Application FileFormat=51/PowerPoint.Application FileFormat=24，go-ole 纯 syscall）/mac Word AppleScript 按包 ID 寻址；`--try-wps`=Win COM（KWPS/KET/KWPP）；`--try-libreoffice`=三平台 soffice --headless 隔离 profile + **目标格式动态**（--convert-to 随输出扩展）；探测层四段式（env 覆盖→PATH→平台动态解析→兜底；**任意安装位寻址**（2026-11-09 定案）：Win 的 ms/wps 走 COM ProgID 注册表自解析（`CreateObject` 即寻址——装哪个盘都行）；Win 的 LibreOffice 优先查注册表 `HKLM/HKCU\SOFTWARE\LibreOffice\UNO\InstallPath`（安装器权威写入，自定义安装位如 D:\Apps 也覆盖；32 位在 WOW6432Node）——目录猜默认位仅兜底 + 盘符扫描（绿色解压版无注册表场景）；**显式指路双通道**：CLI 旗标 `--libreoffice-path <根目录|soffice.exe 全路径>`（进程内覆盖同名 env，值容错目录形态）> 环境变量 `ZPACK_OFFICE_LIBREOFFICE_PATH` > 探测链）；验证=soffice 回读交叉（inline string 产物无 sharedStrings——csv/pptx XML 回读才是互操作铁证）） ；**Rust 起（2026-12-10，P4 第五件）多了两条命令面**：`[--engine-priority <列表>]`——逗号分隔的引擎优先级 `builtin / msoffice / wps / libreoffice`，每一项可写 `引擎=路径` 点名其中一份安装；排前面的先用，没装、这个平台用不了、装了却转不动都记一条 stderr（`跳过 WPS（…），按优先级换下一个`）换下一个，整个列表都没转成才报错并挨个说原因（`按优先级试过 N 个引擎都没转成：…`），与 `--try-*` 互斥、给了多次以最后一次为准；`office detect` 见下一行。引擎层拆成每引擎一对同签名函数（探测 + 转换），调度里不看是哪个引擎；Windows 上不再扫盘符（只查注册表与 Program Files，绿色解压版用 `--libreoffice-path` 指路） | `{"error_info":"..."}` |
| `office detect` | `{"engines":[{"engine":"builtin","label":"内置引擎","installs":[{"label":"内置引擎","version":"0.1.17","usable":true}]},{"engine":"msoffice","label":"Microsoft Office","installs":[{"label":"Microsoft PowerPoint","version":"16.115.3","path":"/Applications/Microsoft PowerPoint.app","family":"ppt","usable":true}],"note":"未检测到 Microsoft Word——…；未检测到 Microsoft Excel——…"},{"engine":"wps","label":"WPS","installs":[{"label":"WPS 文字","version":"12.1.29182","path":"/Applications/wpsoffice.app","family":"doc","usable":false,"note":"检测到 WPS（macOS）但该平台暂无自动化接口——…"}]},{"engine":"libreoffice","label":"LibreOffice","installs":[{"label":"LibreOffice","version":"26.2.3.2","path":"/Applications/LibreOffice.app/Contents/MacOS/soffice","usable":true}]}]}`（**探测本机的转换引擎**（Rust 起，2026-12-10；上面是开发机的真实输出）：四个引擎固定顺序各一行；一份安装 = 一个应用——套件按 Word / Excel / PowerPoint 分，`family` 写它管哪族（doc / xls / ppt），内置与 LibreOffice 三族都管、不出 family；**装了多份全部列出**，排在前面的先用（PATH 上的 → `/Applications` 里的 → 别处的；注册表里并装的几个版本各算一份）；空字段不出（version 探不到、path 为空、note 没有）；`usable:false` 的带 `note`（如 mac / Linux 上的 WPS 没有自动化接口）；这个引擎有哪一族一份安装都没有时，行上带 `note`（没装的原因）。**探测不扫盘、不遍历目录**：mac 问 Spotlight 按包 ID 查一次（所有副本一次返回）与 `/Applications` 固定位，Windows 问注册表与 Program Files，Linux 问 PATH、flatpak / snap 与三个固定路径——装了几份不影响探测耗时；版本号只在这条命令里问（.app 读 Info.plist，其余 `--version`），转换前不问（Spotlight 一次约 50 ms、整条命令约 650 ms，缺省内置引擎完全不探测）。GUI 拿它画「装了什么」，勾选排序后拼成 `--engine-priority`） | `{"error_info":"..."}` |
| `pdf merge <1.pdf 2.pdf...> <输出>` | `{"is_success":true,"output":"<绝对>","inputs":[...],"input_count":N,"page_count":N,"size_bytes":N}` | `{"error_info":"..."}` |
| `pdf extract <输入> --pages 1-3,5,8- [--output]` | `{"is_success":true,"input":"...","output":"...","pages_spec":"...","pages":[N...],"source_page_count":N,"size_bytes":N}`（页码 1 起闭区间；`8-`=到末页、`-5`=首页起；升序去重；**区间末端超出自动截至末页+stderr 提示**（宽尾，同视频剪辑语义）——起始页超出/单页不存在仍报错；缺省输出=同目录 `<名>-extract.pdf`） | 同上 |
| `pdf resize <输入> --size a4\|a4l\|letter\|210x297mm\|595x842 [--pages] [--output]` | `{"is_success":true,"size_spec":"a4","width_pt":595,"height_pt":842,"pages":[N...],"page_count":N,"total_pages":N,"size_bytes":N}`（**页面尺寸统一**——图片型 PDF 各页图片大小不一 → 统一到纸型/自定义尺寸，内容按页缩放；横页 best-fit 保横（a4→A4L），尾缀 `L/P` 强制方向；**文档型拦截·选中页域**（2026-11-08 用户定案修订：只拦**选中页**中的文字页——混合型 PDF 可 `--pages` 圈住图片页避开文字页不连坐；报错**点名具体页码**「第 2、5 页含文字」+ 指路 `pdf info --all-pages` 与 `--force`；`--force` 放行+stderr 警告亦点名页码）；缺省全部页；缺省输出 `<名>-resized.pdf`） | `{"error_info":"..."}` |
| `pdf info <输入> --all-pages` | 同 info + `"pages":[{page,width_pt,height_pt,rotation}]`（全页尺寸+角度+**逐页 text 文字标注**；info 另增 `text_based` 文档型判定——resize 前体检闭环） | 同上 |
| `pdf rotate-left\|rotate-right\|rotate-180 <输入> [--pages 1-3] [--output]` | `{"is_success":true,"input":"...","output":"...","direction":"left","pages":[N...],"page_count":N,"total_pages":N,"size_bytes":N}`（**/Rotate 元数据零损**——同视频写矩阵；方向语义同 image/media 家族；**增量叠加**（已转页再转=累加）；`--pages` 缺省全部页；缺省输出=同目录 `<名>-rotated.pdf`；**mirror 不支持**——PDF 无镜像属性且文本会镜像不可读） | `{"error_info":"..."}` |
| `pdf info <输入>` | `{"is_success":true,"page_count":N,"width_pt":N,"height_pt":N,"width_mm":N,"height_mm":N,"size_bytes":N,"rotation":90}`（尺寸已反映 /Rotate 观看态；rotation=首页角度，0 不出现） | 同上 |
| `image merge <图...> [--reference] <输出>` | `{"is_success":true,"reference":"...","inputs":[...],"output":"...","direction":"vertical","width":N,"height":N,"format":"png","image_count":N,"size_bytes":N}` | `{"error_info":"..."}` |
| `ffmpeg <原版任意参数...>` | **契约唯一例外**：透明代理（进程内直调——ffmpeg CLI 的 main 符号改名后静态链入，`zpack ffmpeg` 即普通 C 函数调用，零释放零子进程，原理见「ffmpeg CLI 进程内直调」节）——stdout/stderr/exit code 均为 ffmpeg 原生语义（stdout 可为二进制媒体流，`pipe:1` 场景必需），不走 JSON 信封；纯构建报「需完整版」 | — |
| `audio convert <输入> <输出> [--bitrate] [--sample-rate] [--mono]` | `{"is_success":true,"mode":"audio-only-output","audio":{"action":"encode","codec":"...","bitrate":N},"size_bytes":N,"ratio":N,"bitrate":N,"sample_rate":N,"mono":true}`；**Rust 起（2026-12-10，引擎小修三）**：产物是无损格式（.wav / .flac）时给了 `--bitrate` 报错「--bitrate 对无损格式 WAV 不生效：它的体积由采样率、位深与声道数决定——去掉这个旗标，或把输出改成 .mp3 / .m4a」（无损编码不吃码率，此前静默忽略）；无损产物流里的 `bitrate` 报 0 | `{"error_info":"..."}` |
| `audio compress <输入> [--bitrate] [--mono]` | 同上 + `"original_bitrate":N`；缺省目标=原始码率 50%（下限 32k）；目标≥原始明确拒绝；**Rust 起（引擎小修三）**：无损源压同一个无损产物（WAV → WAV / FLAC → FLAC）、又没真改声道 / 采样率 → 报错「WAV 是无损格式，按码率压不下去——源与产物都是 PCM，又没改声道或采样率，编出来一样大。要减小体积请用 audio convert 转成 .mp3 或 .m4a；要无损请转成 .flac」，不留产物（此前重编一遍、体积不变，照样报成功和一个没生效的目标码率）；无损产物不出顶层 `bitrate` | 同上 |
| `media info <输入>` | `{"is_success":true,"input":"...","format":"mov","duration_seconds":N,"size_bytes":N,"rotation":N,"display_width":N,"display_height":N,"video":{"codec":"h264","bitrate":N,"width":N,"height":N,"fps":N,"sar_num":N,"sar_den":N,"color_space":"unknown","is_vfr":false,"sample_rate":0,"channels":0},"audio":{同构,"sample_rate":44100,"channels":1},"suggestions":[{"kind":"codec-generation","order":3,"flag":"--codec hevc","note":"...","estimated_ratio":0.55}],"bakeable":[]}`（没有的那一路流为 null；**内嵌封面不算视频流**——Rust 换栈起，带封面的音频文件 `video` 为 null） | `{"error_info":"..."}` |
| `media preset [ID]` | 列表：`{"is_success":true,"count":N,"groups":[{"group":"apple","presets":[{"id":"appletv","name":"Apple TV 高清","container":"mp4","max_size_bytes":0,"note":"..."}]}...]}`；单档：`{"is_success":true,"id":"youtube","name":"...","group":"social","container":"mp4","width":1920,"height":1080,"video_bitrate":8000000,"audio_bitrate":128000,"max_size_bytes":0,"note":"..."}` | 同上 |
| `media rotate-left\|rotate-right\|rotate-180\|mirror\|flip <输入> <输出> [--bake]` | 同 convert 的结果结构，`mode` = `transform-matrix`（零损写 display-matrix，编码不变）或 `transform-bake`（烤入重编码；mirror / flip 恒烤入） | `{"error_info":"..."}` |
| `media bake <输入> <输出>` | 同 convert 的结果结构 + `"baked":["rotation","sar"]`（无可烤 = `[]`，此时走 remux），`mode` = `bake` | 同上 |
| `media screenshot <视频> [--time 5.5 \| --every 10s \| --count 10 \| --times 5,10,15] [--output 路径 \| --output-dir 目录] [--format jpg\|png\|webp]` | 单帧：`{"is_success":true,"input":"...","output":"...","timestamp_seconds":N,"width":N,"height":N,"size_bytes":N}`；多帧（`--every` / `--count` / `--times`）：`{"is_success":true,"input":"...","frames":[单帧结构...],"count":N,"output_dir":"<绝对路径>"}`。缺省取中间帧；画面按观看方向出（自动旋转生效）；多帧文件名 `<基名>_<序号>.<格式>`，序号位数与总数对齐；`--every 0` 给 `count:0` 的空结果（Go 一声不吭地退出 0） | 同上 |
| `media cover <输入视频> <封面图> [--output 路径]` | `{"is_success":true,"input":"...","output":"...","cover_image":"...","width":N,"height":N,"size_bytes":N}`（内嵌封面 attached_pic：画面流原样拷贝、封面转 MJPEG；视频文件的封面拉到画面的显示尺寸，纯音频文件用封面图自己的尺寸；已有的封面被替换；音频与字幕放得进目标容器就原样拷、容器不认的编码重编——m4a → mp3 可用。缺省输出 `<基名>_cover<原扩展名>`） | 同上 |
| `media insert-frame <视频> <封面图> [--front\|--back] [--output 路径]` | `{"is_success":true,"input":"...","output":"...","position":"front","width":N,"height":N,"codec":"h264","size_bytes":N}`（在开头 / 末尾插一帧封面画面，时长 +1 帧；插在开头时音频相应延后。缺省 `--front`、输出 `<基名>_framed<原扩展名>`） | 同上 |
| `media clip <视频> --seconds-from 起始秒 --seconds-to 结束秒 [--frame-from N --frame-to M] [--output 路径]` | `{"is_success":true,"input":"...","output":"...","start_time_seconds":N,"end_time_seconds":N,"duration_seconds":N,"mode":"exact","size_bytes":N}`（**帧精确** `[from, to)`：给帧号时按帧率换算、`to` 缺省 = `from` 的下一帧；`end` 超过时长截到末尾；视频按容器重编、音频与字幕放得下就照拷。缺省输出 `<基名>_起-止s<原扩展名>`） | 同上 |
| `media merge <视频1> <视频2> [视频3...] [--reference 基准路径] --output 路径` | `{"is_success":true,"reference":"...","inputs":[...],"output":"...","width":N,"height":N,"codec":"h264","video_count":N,"size_bytes":N}`（以基准视频——缺省第一个——定分辨率、帧率与编码，其余按比例缩入基准画幅并补边；各段音频依次接起来，没有音轨的段补静音） | 同上 |
| `media speed <视频> --factor 1.5 [--pitch-match] [--output 路径]` | `{"is_success":true,"input":"...","output":"...","factor":N,"original_duration_seconds":N,"output_duration_seconds":N,"width":N,"height":N,"codec":"h264","size_bytes":N}`（factor > 1 加速、< 1 减速；缺省保音调，`--pitch-match` 音调跟随速度；音频保留。缺省输出 `<基名>_<倍率>x<原扩展名>`，快放一位小数、其余两位） | 同上 |
| `burn devices` | `{"devices":[{"index":0,"path":"/dev/disk2","vendor":"...","product":"...","media":"CD-R","status":"blank"}]}`（**Rust 起**（2026-12-10）：mac 的枚举直接调系统 DiscRecording.framework，Windows 直接调系统内置 IMAPI2 COM 接口（`IDiscMaster2` / `IDiscRecorder2` / `IDiscFormat2Data`，零外部 DLL、自动跳过只读虚拟光驱）——拿到的都是结构化字段（厂商、型号、介质类型、空白 / 可追加）；`path` 在 mac 上是介质的设备节点（`/dev/diskN`，没放盘时不出现）、Linux 是 `/dev/srN`、Windows 是挂载盘符（如 `E:\`）；`media` 是 CD-R / DVD+RW / BD-RE 这样的写法，`status` 是 blank / appendable / full / no-media；空字段不出。无光驱=空数组也算成功） | `{"error_info":"..."}` |
| `burn <镜像.iso\|目录\|文件...> [--device N] [--speed N] [--volid 卷标] [--mode multi\|mastered\|live] [--close] [--blank] [--no-eject] [--temp-dir 目录]` | `{"image":"<绝对路径或imapi2-session:盘符>","size_bytes":N,"mode":"multi","close":false,"blank":false}`（**Rust 起**（2026-12-10）：目录 / 文件做成光盘镜像走纯 Rust 的 hadris（ISO9660 三级 + Joliet + Rock Ridge，进程内完成——不再起 hdiutil makehybrid、也不建硬链接暂存目录）；**有超过 4 GiB 的文件自动改做 ISO + UDF 桥**（UDF 1.50）；Windows 刻录走系统内置 IMAPI2（空白盘 / `--blank` / 现成镜像走 `IDiscFormat2Data::Write`，可追加盘多区段续刻走 `IFileSystemImage::ImportFileSystem` 保留原盘旧文件与卷标，并挂接实时进度条与 `CancelWrite` 安全取消）；`--volid` 生效（只收 A-Z / 0-9 / 下划线，最长 30 个字符，有字符被丢掉时 stderr 说一声；空白盘没给时取单个目录输入的名字，Windows 多区段续刻没给时沿用原盘卷标）；单个普通文件也能刻；`size_bytes` 是真正刻进光盘的数据大小；`--temp-dir` 是临时镜像/暂存目录的落点，到真需要时才建目录；`--mode live` 各平台都暂不支持；一台刻录机都没有时先停下来说清楚「未检测到刻录机……」，不白做一遍镜像，刻录失败的原因进 `error_info`） | 同上 |
| `skill --install [目录]` | `{"is_success":true,"skill":"zpack","installed":["<绝对路径>"],"size_bytes":N}`（无目录参数=探测 `~/.claude/skills`/`~/.agents/skills` 等全部命中处） | 同上 |

### stderr 过程日志（可忽略，不影响结果判断）

所有 stderr 输出格式统一为：`[YYYY-MM-DD HH:MM:SS] 消息内容`（无级别标签即常态——单级类别是零信息装饰；标签位为未来例外级 WARN 预留，出现标签本身就是信号）

**统一开始日志**：每个命令入口 stderr 恒一行 `zpack <命令名> 开始执行`——由 cli 装配层（root 的 PersistentPreRun）一处约束全部命令；只记命令名**绝不记参数**（参数可能含密码/密钥，落终端即泄密）。

| 类型 | 触发场景 | 示例 |
|---|---|---|
| **进度条** | 操作耗时 >5 秒时每 5 秒采样 | `压缩中 ███████░░░░░░░░░░░░░░░░░░░░░░░░ 25.0% \| 500.0MB/2.0GB \| 100.0MB/s \| 1/4 文件 \| 剩余 15秒` |
| **GBK 名修复** | 解压遇非 EFS 且非 UTF-8 文件名 | `条目名按 GBK 解码: "ÖÐÎÄ" -> "中文"` |
| **跳过已存在** | 解压遇已有文件且无 --force | `跳过已存在: /path/to/file.txt` |
| **分卷创建** | --volume-size 切分时每卷一条 | `分卷 /path/to/out.zip.001: 65536 字节` |
| **部分加密降级** | rar 混合密码预扫降级 | `部分加密 rar：预扫降级，根目录按归档基名保守包裹` |
| **密码错误跳过** | rar 逐文件密码不匹配 | `密码错误跳过: b.txt` |
| **HSA 降档** | 压缩遇不可压大文件降 Store | （进度条中的百分比变化体现） |

### 调用方（AI/GUI/脚本）消费指南

```bash
# 只拿最终结果（推荐）——stdout 解析一次 JSON 即可
result=$(zpack compress 目录/ --output out.zip 2>/dev/null)
# result = {"is_success":true,"archive":"/abs/path/out.zip","file_count":5,"size_bytes":12345}

# 判断成功失败
echo "$result" | python3 -c "import json,sys; r=json.load(sys.stdin); exit(0 if r['is_success'] else 1)"

# 同时看进度（实时）——stderr 管道到终端
zpack extract big.zip 2>&1 | tee /dev/stderr | python3 -c "import json,sys; r=json.load(sys.stdin); print(r)"

# 完全静默（脚本/CI）——只看退出码
zpack compress 目录/ --output out.zip > /dev/null 2>&1 && echo "OK" || echo "FAIL"
```

## 命令规格（2026-11-02 扁平化定案：无格式子命令）

**`zpack compress <目录|文件...> [--output out.zip|out.tar|out.tar.gz] [--exclude 名称]... [--level 0-9] [--jobs N]`**
- **写格式由 `--output` 扩展名决定**：`.tar` → tar、`.tar.gz`/`.tgz` → tar.gz、`.7z` → 7z（官方 C++ 直调引擎）、其余（含缺省 `CWD/<首输入名>.zip`）一律 zip；已存在则覆盖；**`--volume-size <尺寸|模板>`** 分卷创建（100MB/1GB/64KB/65536 人读格式；**模板**（2026-11-04，大小写归一）：`gmail`25MB／`cd650`650MB／`cd`=`vcd`700MB／`fat32`4GiB-1／`dvd`=`dvd5`4.7GB／`dvd9`8.5GB／`bd`=`bd25`25GB／`bd50`50GB——介质标称容量 **SI 十进制精确字节**，与数字后缀的二进制 1024 基并存；格式无关字节切分 `.001/.002/...`，cat 即还原；**整档 ≤ 单卷大小时不切分——保持原文件名，不产孤零零的 .001**；下限 64KB=65536；tar/zip/tar.gz 通吃）
- **`zpack compress <目录|文件...> --output out.zip --password <值>`** 加密 zip 写入（WinZip AES-256 AE-2，零第三方依赖——PBKDF2/AES-CTR/HMAC 反向使用读取侧原语；`--password-table` 密码表支持逐文件密码；已知限制：p7zip 17.05 旧版不识别，自产自解+主流新版 7-Zip 待验证）
- **`.zpackignore`**（gitignore 语义）：输入目录根/CWD 的 `.zpackignore` 自动生效——glob 模式、`#` 注释、`!` 反选、`/dir/` 目录限定、`/root` 根限定；`.zpackignore` 自身始终排除
- 通用：默认排除系统垃圾（`.DS_Store`/`__MACOSX`/`Thumbs.db`/`desktop.ini`/`._` 前缀）；`--exclude` 按名精确匹配；目录以目录名为包内根前缀、多文件平铺进包根；中途失败删半成品；空目录不保留；非法 UTF-8 文件名报错；**`--temp-dir <目录>`**（2026-11-04，compress/extract/convert/bench 四命令通用）：临时落点指定（zip 分块溢写/convert 中转/bench 语料/cab 大文件夹溢写），缺省系统临时目录（Windows 上 %TEMP% 几乎总在 C: 盘——大转换指定到目标盘规避系统盘空间紧张）；指定目录不存在自动 MkdirAll；用后即清（只删自己的子目录，不动用户基目录）
- zip 专属：`--level` 默认 6（0=全 Store）；`--jobs` 默认 `min(核数,32)`、压缩侧上限 64，1-64 严格校验；**条目级并行**（有界共享任务队列抢占 + 线程内 `ChunkDeflater::reset()` 复用，主线程按收集顺序直写落盘，同输入跨 `--jobs` 产出字节确定；非空小条目压完不小于原长自动回退 `METHOD_STORE`，0 字节空文件保持 `Deflated`）；**大单文件 128KB 分块并行**（**阈值 0x40001=256KB+1**；单次打开顺序读盘 + 内存滑动保留前块尾 ≤32KB 字典；非末块 sync-flush 缝合、末块 final；分块 CRC 用 `crc32_combine` 拼合）；**HSA 前置直通**（不可压扩展名 42 种 + 魔数二次佐证 → Store）+ **HSA 运行时降档**（累计满 30MiB(0x1e00000) 且压缩比 ≥99% → 剩余块降 level 0；%PDF 首块豁免；滞后窗钉死 `HSA_DECISION_LAG=8` 保跨 `--jobs` 逐字节确定性，30MiB 临界区外放开栅栏满并发派单）；包内文件名强制 UTF-8（EFS 位 bit 11）
- tar 专属：**tar.xz / tar.zst / tar.bz2 写入**（Rust 全原生：gzip 并行 1..=64、zstd 在 `--jobs > 1` 开启静态 `libzstd` 原生多线程 `zstdmt`——注意多线程 `tar.zst` 同 `--jobs` 确定但不承诺跨 `--jobs` 逐字节一致、xz 走 `lzma-rust2`、bzip2 走纯 Rust `libbz2-rs`，`.txz`/`.tzst`/`.tbz2` 短扩展名全支持）；PAX 格式确定性写入（Uid/Gid/Uname/Gname 归零、ModTime 截秒、权限只取 perm 位）；符号链接原样保留（tar 惯例；zip 才解引用）；`--level` 作用于全部压缩壳；流式拷贝内存有界
- 输出：`{"is_success":true,"archive":<绝对路径>,"file_count":N,"size_bytes":N}`（字段 2026-11-02 由 `zip` 更名 `archive`，多格式语义）

**`zpack extract <归档> [--output 目录] [--jobs N] [--force]`**
- **解压失败 / 取消后的收尾**（Rust 起，2026-12-10）：已写出的文件照旧不回滚；但**这一轮才建出来、还空着的目录一并收走**（解压根与条目目录都在内——此前密码错一次就在盘上留一地空壳）。只有「建之前确实不在」的路径才进登记（`archive/writeout.rs` 的 `CreatedDirectories`，按线程装、工人线程各带一份指向同一份登记），删只用 `remove_dir`——原先就在的输出目录、装着文件的目录一概不碰。
- **读格式靠魔数识别不靠扩展名**：zip（PK 前缀 + SFX 兜底——EOCD 尾部定位）/ tar 四压缩壳 tar.gz/tar.xz/tar.bz2/tar.zst（压缩流魔数 + 内层 ustar 佐证）/ tar（ustar@257，覆盖 ustar/PAX/GNU 三系）/ **gzip·bzip2·zstd·xz·lz4·lzip 单流 + brotli（.br 扩展名门控）+ .Z（compress LZW，libarchive 公开算法移植）+ uuencode/xxencode（begin 头行嗅探，.xxe 扩展名区分；内嵌文件名优先，.uue/.xxe 裸体流不支持）**（非容器，解出为单文件，名=基名去压缩扩展名或内嵌名；跳过/覆盖语义同容器）/ **`.001` 顺序分卷**（首卷自动拼段 `.002/.003…` 为逻辑单文件后按内层魔数分发——zip 分卷即通；内层非归档则拼接还原单文件）；**7z 读取**（bodgit/sevenzip，随机访问，加密读取经 `--password`（`NewReaderWithPassword`）——连 mhe 加密头都解）；**rar 读取**（nwaples/rardecode v1.1.3，自家多卷命名自动续卷，创建法律禁止，v1.1.3 头无链接标记→rar 符号链接按普通文件落地）；**wim 读取**（nradchenko/go-wim，LZX 按需解码，多镜像按 N-镜像名/ 平铺；局限：LZMS/ESD、XPRESS、重解析点不支持——**Rust 侧（2026-12-09 起）换成 wim-format**：LZX / XPRESS / LZMS / 固实 / 可管道、符号链接与目录联接按链接落地、数据校验 SHA-1，分卷 wim 明说暂不支持）；**cab 读取**（MSCF + 存储柜直拷 + MSZIP 逐块独立 deflate 配 32K 跨块预置字典 + LZX ChunkDecoder 含 Intel E8 翻译——LZX+E8 已 7z 字节级交叉验证；Quantum 明确报暂不支持、跨柜多卷暂不支持）；**ar 读取**（GNU name///长名表//与 BSD #1/len 双命名系，纯 ReadAt 定位）；**asar 读取**（Electron 双 pickle 头 + JSON 目录，.asar 扩展名门控，unpacked 条目读兄弟目录）；**iso9660 读取**（kdomanski/iso9660，Rock Ridge 名生效，Joliet 名暂按基础层读——局限）；伪头/损坏明确报「无法读取 <格式> 归档」；无法识别报错（分卷源则回退还原）；**压缩壳在能解出一个头块之前就坏了**（2026-12-11）：`无法读取 <gzip|bzip2|xz|zstd> 归档: <解码层的原因>`——嗅探带原因类别（`SniffFailure::{NotAnArchive, Damaged}`），只有「不是归档」才按原始字节拼接还原，流坏了的分卷照实报坏（此前当成单流格式，list / test / info 报「暂不支持列出 gzip 格式内容」，把坏文件说成功能缺口） **Rust 侧（2026-12-09 起）**：读侧全部格式（zip / tar 系 / 单流 / `.001`、7z / rar / cab / wim / iso / ar / asar）的 `extract / list / test / info` 已原生（sevenz-rust2 / rars / 自写容器头 + ms-compress / wim-format / atlas-iso9660 + Joliet 优先适配 / ar 与 asar 自写），Go 侧的几处缺陷在 Rust 修掉、行为差异逐条记在「Rust 换栈」P2b 进度与差分 skip 理由里。
- **`--password-table <文件>`**（边角功能，2026-11-03）：密码映射文件，每行 `匹配模式=密码`（精确文件名或 glob，`*=default` 兜底，`#` 注释）；**zip 逐文件独立生效**（随机访问+桥接解码器天然支持），rar/7z 取 `*` 通配命中作整档单密码（顺序流架构限制——逐文件多密码需多遍扫描，暂不做）；优先于 `--password` **Rust 侧（2026-12-09 起）**：7z 逐压缩块、rar 的非固实单卷归档逐条目取密码——混合密码归档配密码表四个文件全解出；固实流 / 多卷 / 加密头的 rar 仍是整档单密码（顺序流只认一个密码）。
- 通用：`--output` 显式指定直接解进去；缺省智能解压（unar 语义）：单根直落当前目录、散装包一层以归档基名（`.tar.gz`/`.tgz` 剥复合后缀）命名的根目录（**当前目录最多出现一个新目录**）；`--force` 覆盖、**缺省跳过**已存在（O_EXCL 原子探测 + `skipped` 计数，保护已改动文件）；GBK 文件名修复（非 EFS 且非 UTF-8 → GBK 尽力解码，逐条 stderr 日志）；路径穿越防护（反斜杠归一后绝对路径/盘符/`..` 段拒绝）；重复条目名拒绝；校验自动
- zip 专属：**加密读取**（WinZip AES + ZipCrypto，`--password` 值——零第三方依赖自实现 PBKDF2/AES-CTR/HMAC）；zip64 自动；空目录条目照建；`--jobs` 并行解压（缺省 `max(1, 核数/2)`、硬上限 32、≤文件数）
- tar 专属：符号链接保留（相对链接放行；绝对/盘符/以条目目录锚点解析后逃出归档根拒绝）；硬链接按归档内成员复制落地（Windows 无特权可用）；设备/管道条目拒绝；GNU sparse 透明读取；**预扫全验后动工**（tar 顺序流无随机访问：预扫+解出两遍读，`--jobs` 不参与）
- 输出：`{"is_success":true,"output":...,"file_count":N,"size_bytes":N,"skipped":N}`

双向进度每 5 秒 stderr，操作耗时 >5 秒时输出进度条（`压缩中 ███████░░░░ 25.0% | 500.0MB/2.0GB | 100.0MB/s | 1/4 文件 | 剩余 15秒`）；<5 秒不输出（合理——秒级操作无需进度）。格式详见输出契约节。

**`zpack hash <文件...> [--algorithm 算法] [--expect 值] [--output 清单] [--check 清单]`**（2026-11-04）
- 算法：`md5/sha1/sha224/sha256/sha384/sha512/crc32`（纯标准库零新依赖；crc32=IEEE 多项式，zlib/zip 同款）；缺省 sha256；算法名大小写/连字符归一（`SHA-256`=`sha256`）；1MB 流式读取内存有界
- 四形态：缺省=计算（多文件逐条）；`--expect <hex>`=单文件校验（恰好一个文件；匹配 exit 0 / 不匹配 exit 1 结构化 JSON 含实算值——脚本用退出码、GUI 用字段）；`--output <清单>`=生成校验清单（shasum 文本格式 `<hex><两空格><原路径>`，`shasum -a N -c` 直接可验——双向互操作已入验收）；`--check <清单>`=批量校验（算法按 hex 长度自动判定：8=crc32/32=md5/40=sha1/56=sha224/64=sha256/96=sha384/128=sha512，混合清单可；相对路径以清单所在目录为基准；`#` 注释行跳过；任一不匹配/缺失 exit 1）
- 退化：未知算法/路径不存在/目录/expect 长度不符或非十六进制 → error JSON + exit 1

**`zpack skill [--install [目录]]`**（2026-11-04，agent 消费端自描述）
- SKILL.md 经 `go:embed` 内嵌于二进制——单文件分发且文档与版本永不漂移；`zpack skill` 输出全文，`--install` 探测 `~/.claude/skills`/`~/.agents/skills`（家目录级）与 `./.claude/skills`/`./.agents/skills`（项目级，仅当已存在）全部安装，或显式指定目录；安装文件与 `zpack skill` stdout 逐字节一致
- 内容=输出契约+命令速查+配方（从 AGENTS.md 提炼，给消费端 agent 渐进披露：frontmatter description 常驻、正文按需加载）

**`zpack media convert|compress ...`**（2026-11-05，go-astiav 进程内引擎 + 决策层；**2026-12-10 起引擎与决策层由 Rust 接管**——命令面与成功输出契约不变，被 Rust 修订的口径在条目里标了「Rust 起」，来龙去脉见「Rust 换栈」P4 第三件）
- `media convert <输入> <输出.mp4|mkv|mov|webm|mp3|m4a|flac|opus|wav>`：**尽量无损三级瀑布**（SmartRender 矩阵复刻）——①目标容器全兼容且无旋转→remux 全流拷贝（bit-exact）②视频兼容音频不兼容→拷视频+转音频 ③视频不兼容→全编（码率跟随源=autoMask bit3 语义；**Rust 起是「质量跟随源 + 源码率封顶」**——Go 的「跟随源」从没真正生效）；音频容器输出→丢视频抽音轨（同编码拷贝/异编码转）；跨容器 remux 清 codec_tag 由目标 muxer 重分配
- `media compress <输入> [--output 路径] [--target-size 50%|100MB|cd|dvd]`：**业界主流公式族**——总码率=目标×8÷时长×0.99；音频>128k 降 128k、≤128k 保留；视频=总−音频（下限 32k）；下限保护=原始×10%+音频大小（低于报错）；纯音频=码率全给音频；缺省 --target-size 50%、输出缺省同名 .mp4
- 纯 Go 构建（CGO_ENABLED=0）media 命令报「需完整版」不崩；完整版走 build_cli/ 产线（mac 已验证：brew libav 动态链接）
- **预设库**（2026-11-05）：`media/presets.json`（官方公开规格整理，社区共建=直接改 JSON 提 PR）——`media preset` 列表/详情；`--preset <ID>` 施加约束（convert：容器+缩放上限（只降不升保比例 FitWithinBox 偶数对齐）+码率上限（源超 1.1× 强制重编）；compress：max_size_bytes 为目标，**源已达标 → 直拷贝 remux + already_fit:true 不浪费画质**）；起步集 8 档：youtube/bilibili/douyin（social）+ gmail/discord/wechat 25MB（messaging）+ iphone/appletv（apple）
- **media info 体检**（2026-11-05）：探测事实（容器/时长/尺寸/帧率/双流码率/旋转）+ **确定性压缩建议**（`suggestions[]`：resolution→`--screen 1080p`（像素密度不变）、codec-generation→`--codec hevc`（代际系数 0.55）、bitrate-inflated（bpp>0.25 健康度）、audio 降 128k）——AI/用户先读报告再挑旗标，建议规则全可单测；**skill.md 已写入 Agent 工作流：先 info 体检 → suggestions 按 order 排序（1=bake 先行 2=几何/码率 3=换码）→ flag 拼旗标 → 查 mode/ratio 报告损益**
- **几何变换命令**（2026-11-05）：`media rotate-left|rotate-right|rotate-180|mirror <输入> <输出>`——旋转族**默认零损写 display-matrix**（源无矩阵时秒级、编码字节不变；PSNR 对照验证与烤入路径同向）+ `--bake` 强制烤入（transpose 无损像素重排+重编码）；源已有矩阵自动降级烤入（SideData Add 不可替换）；mirror 恒烤入（矩阵镜像播放器支持不可靠）；±90° 编码目标宽高自动对调；`--bake` 烤入**净角度**（源旋转+命令增量——源矩阵随重编丢失必须一并烤实）；**convert --bake 已退休**（2026-11-07）——物理化统一走 `media bake` 一级命令；media info 的 rotation 恒显示（0=无）+ `display_width/display_height` 显示尺寸（±90° 与存储对调）
- **正交指令**（2026-11-05）：`--screen 2160p|1440p|1080p|720p|480p|360p`（尺寸上限，只降不升保比例）与 `--codec h264|hevc|vp9|av1`（换码，容器白名单校验）——convert/compress 通用，可组合（如 4K→`--screen 1080p --codec hevc`）；指令与决策矩阵协作：需缩放或换码≠源 → 强制 full；`--screen` 与 `--preset` 互斥（预设自带适配框）；`media info` 的 `suggestions[].flag` 直接对应此二旗标（skill 闭环）
- **正交指令**（2026-11-05）：`--screen 2160p|1440p|1080p|720p|480p|360p`（尺寸上限，只降不升保比例）与 `--codec h264|hevc|vp9|av1`（换码，容器白名单校验）——convert/compress 通用可组合（4K→`--screen 1080p --codec hevc`）；与决策矩阵协作：需缩放或换码≠源 → 强制 full；`--screen` 与 `--preset` 互斥；`media info` 的 `suggestions[].flag` 直接对应此二旗标（skill 闭环）
- **旋转与字幕（2026-11-05 修复，原 v1 局限①②）**：旋转读 display-matrix 侧数据（2016+ 手机标准）+ 旧式 rotate 标签兜底——remux 时矩阵随流参数零损保留（旋转不再否决直拷），重编时 transpose 烤入（无损像素重排，方向经 ffmpeg autorotate 参考帧 PSNR 对照验证）；字幕轨按容器兼容表保轨（mkv 全兼容/mp4 mov_text/webm webvtt），不兼容丢弃**必告警**（stderr `跳过字幕流 #N`）——**Rust 起文本字幕真会转**（srt → mov_text / webvtt 保轨），转不了的（位图字幕进 mp4 / webm）才丢弃并告警
- **可烤元数据 #2 SAR**（2026-11-06）：像素宽高比探测（StreamProbe sar_num/sar_den）→ info 显示尺寸 SAR 感知（720x576 SAR16:15 显示 768x576）+ aspect-ratio 建议；缩放路径归一方像素（scale 后 setsar=1 滤镜 + encCtx SAR 同步 1:1——只做滤镜会被流级 SAR 盖掉双重校正）；适配（--screen/--preset）全部在显示坐标系（DisplayDims = 存储×SAR±90°对调）
- **bake 一级命令**（2026-11-07）：`media bake <输入> <输出>`——显示元数据物理化的统一入口（把散在 convert --bake/rotate --bake 的能力收拢）；info 的 `bakeable` 字段直接回答「本文件可烤什么」（当前：rotation+sar；判定就绪待接：interlace/color-range）；无可烤 → remux 幂等（`baked:[]` 恒出而非缺省——v2 omitzero 保指针空数组可见）；`suggestions` 有 `bakeable` kind 指路
- **`zpack image ...`（2026-11-08 HDR 解码 + EXIF Orientation 定向链）**：HDR 图片走 astiav 通道（零新增依赖）——EXR（OpenEXR gbrpf32）与 Radiance HDR（RGBE→float）读取：SDR 值域（max≤1.05）直通保逐位一致，真 HDR 扩展 Reinhard 滚降（白点→1.0，纯函数表驱动单测+python 直造 EXR 手算值端到端验证）；AVIF 归 HEIC 家族通道——**修复潜伏 bug：ConvertHEIC 的 execFFmpeg 是空壳（HEIC/AVIF convert 从未真工作）**，现经 astiav 首帧解码 + sws（Bicubic 对齐 ffmpeg CLI）——与 ffmpeg rgba64le 逐位等价；纯构建侧 stub 报「需完整版」；JXL 待 ffmpeg 构建带 libjxl 再收编。ICC→sRGB 仍缓期。：图片界的"可烤旋转"=EXIF Orientation（JPEG APP1/TIFF IFD0 零依赖解析）；**处理路径读取即定向**（convert/compress/resize/merge/几何变换一律先物化为观看态像素——zpack 输出不携带 EXIF，不定向则 orientation≠1 照片产出横倒）；`image info` 如实报告存储尺寸+orientation+display 尺寸（5-8 对调）；方向经 ffmpeg autorotate 四象限交叉验证。PPI 密度元数据（JFIF/pHyS）=打印尺寸契约，烤入路径=`resize --ppi`；ICC→sRGB 缓期（纯 Go 无零依赖 ICC 解析）。**2026-12-10 起（Rust）**：HEIC / AVIF / JXL / EXR / HDR 的像素解码走内置 ffmpeg 子进程，`image` 的每条命令都认这几类输入，透明通道与 `irot` 旋转都落进像素——见「Rust 换栈」P4 第四件。

**`zpack audio convert|compress|info ...`**（2026-11-08，音频与视频分家——同一 astiav 引擎、独立命令面）
- `audio convert <输入> <输出.mp3|m4a|flac|wav|ogg|opus>`：跨格式互转 + 质量旗标 `--bitrate 128k`/`--sample-rate 44100`/`--mono`（aformat 滤镜自动重采样/混音下变换）
- `audio compress <输入> [--bitrate 64k] [--mono]`：**缺省压到原始码率 50%**（下限 32k），`--output` 缺省就地覆盖；目标≥原始明确拒绝（要转格式用 convert）；同格式+指定码率=强制重编码（决策矩阵直拷被质量旗标否决——质量旗标干预时视频容器走 audio-only 模式拷视频+重编音频，不丢视频流）
- `audio info <输入>`：复用 media info（音频流探测）
- 实测：320k 402KB → 160k 201KB（50.0%）→ 64k 80KB（20%）；--mono/--sample-rate 经 ffprobe 交叉验证落地

**`zpack media` 的六个剪辑类子命令**（screenshot / cover / insert-frame / clip / merge / speed——随首批交付，输出契约见上表；**Go 版的产物不可靠，2026-12-10 由 Rust 引擎重做**，毛病清单在「Rust 换栈」P4 第三件）。共同规则：
- 这六个子命令关了 cobra 的旗标解析：未知旗标静默忽略、也不吃后面的值——`--output` 的值靠第三个位置参数接住（`media cover a.mp4 c.jpg --output x.mp4` 的输出就是 x.mp4）；用法文案与缺值报错原文见 Go 的 `cli/media.go`，Rust 逐字移植
- 缺省产物落在源文件旁边：截图 `<基名>_shot.<格式>`、封面 `<基名>_cover<原扩展名>`、插帧 `<基名>_framed<原扩展名>`、截取 `<基名>_起-止s<原扩展名>`、变速 `<基名>_<倍率>x<原扩展名>`（快放一位小数、其余两位）；多帧截图落在 `--output-dir`（缺省源所在目录），文件名 `<基名>_<序号>.<格式>`、序号位数与总数对齐
- 重编时编码器跟着输出容器走（h264 源进 webm 出 vp9 + opus；aac 进 webm 重编成 opus，放得下的原样拷）；质量跟随源、源码率封顶；字幕放得下就拷、文本字幕转成容器认的编码
- 失败不留半成品、不动输出路径上已有的文件：先写同目录的临时文件 `.zpack-<pid>-<序号><扩展名>`，写完才改名顶上去（`media compress` / `audio compress` 就地覆盖也走这一套，Rust 引擎的每一次编码都是）

Go 版的已知局限 v2（**媒体家族自 2026-12-10 起由 Rust 引擎接管，见「Rust 换栈」P4 第三件**）：文本字幕互转（srt↔mov_text）未做（不兼容即丢+告警）——Rust 版已补上（mp4 → mov_text、webm → webvtt，内容能原样读回；真放不下的才丢弃并告警）；两遍编码阻塞于 astiav v0.43 未暴露 stats_file/stats_in（上游暴露后半天接上，或改采样逼近法）；单遍编码目标偏差实测 ±5%（易压内容欠靶更大）

