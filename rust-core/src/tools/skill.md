---
name: zpack
description: 单二进制零依赖文档媒体工具箱（stdout 恒一条 JSON、exit 0/1）。压缩/解压（zip/7z/tar 系写，26 种读格式含 7z/rar/分卷/加密）；归档互转与 hash 校验；视频 convert/compress/clip/merge/rotate/screenshot/cover/m3u8 离线合并/字幕互转；音频互转混音压缩；图片 convert/compress/resize/旋转/裁切/水印/调色/长图拼接/HEIC/SVG/ICNS/QOI/PSD/EXE 图标/双向实况照片/单文件内嵌 PP-OCRv5 离线识字与多模式隐私打码；离线二维码生码/多码识别/A4 拼版 PDF；PDF 编辑/合并/拆分/压缩/加解密/内嵌原图提取/扫描页 PP-OCRv5 提文字；Office 转新版/宏清理/表格互转/文本提取/原图提取（含旧版 DOC/XLS/PPT 内存直提）/OFD 发票转矢量 PDF；字体 WOFF2 全向互转、skera 子集化+自动 CSS、70KB 词频网页分包与 TTC 合集直选；免 Calibre 电子书与漫画互转；跨平台光盘刻录与 RW 整盘擦写；按选中路径 suggest 智能推荐操作；内置 ffmpeg CLI 全量透传。
---

# zpack 参考手册

## 1. 输出协议

| 项 | 规则 |
|---|---|
| stdout | 恒一条 JSON：成功 `{"is_success":true,"data":{...}}`；失败 `{"is_success":false,"error_info":"人类可读原因"}`。例外（纯文本）：`base64 encode/decode`（无 --output）、`crypto encrypt/decrypt`（无 --output）、`crypto password`、`crypto uuid`、`json get`、`skill`（无 --install）、`ffmpeg`（原版透传） |
| 退出码 | 成功 0 / 失败 1。判定类（`test`、`hash --expect`、`hash --check`）结论为否时 exit 1 但 JSON 仍带完整 data 字段 |
| stderr | 过程日志（进度条/警告/钳制提示），可整体忽略（`2>/dev/null`）不影响结果判断 |
| 确定性 | 同输入产出字节确定；数值旗标非法/越界即报错退出；未知旗标静默忽略 |
| 通用旗标 | `--quiet`（抑制过程日志）；全部命令 `--help`/`-h` 恒可用 |
| Ctrl+C | 一次=清理半成品后退出；两次=立即退出 |

## 2. 通用值格式

- **页码规格**（PDF 族统一）：`1-3,5,8-`——1 起**双端闭区间**（`1-3` = 第 1、2、3 页，含两端）；`8-`=到末页；`-5`=首页起第 5 页；升序去重；末端超出总页数自动截至末页 + stderr 提示；起始页/单页不存在报错
- **时间/帧区间**（media clip 专用）：**左闭右开 `[from, to)`**——`--seconds-from 2.5 --seconds-to 7.8` = 从 2.5s 起（含）到 7.8s 前（不含）的帧，恰在 7.8s 及之后的帧**不取**；帧号形态同语义（`--frame-from 75 --frame-to 234` = 第 75…233 帧）。设计目的：相邻区间可无缝拼接——`[0,5)` + `[5,10)` = 完整覆盖，边界帧零重复零丢失（Python 切片惯例）。**注意与页码规格不同：页码双闭、时间/帧左开右闭不可混用直觉**
- **体积**：`65536`（字节）| `5KB` | `64KB` | `100MB` | `2GB`
- **尺寸**（视频/图片）：`1920x1080`

## 3. 命令

### 3.1 compress——打包压缩

用途：把目录或文件打包成归档用于分发、备份、体积缩减；支持加密与分卷（按邮件/介质容量切分）。

```
zpack compress <目录|文件...> --output <路径> [旗标]
```

写格式由 `--output` 扩展名决定：`.zip`（缺省）/`.7z`/`.tar`/`.tar.gz`/`.tgz`/`.tar.xz`/`.tar.bz2`/`.tar.zst`（`.7z` = 官方 7-Zip C++ 引擎静态直调，AES-256 加密连文件名一起加密）。

旗标：`--password <值>`（zip AES-256；7z AES-256 连文件名加密）| `--password-table <文件>`（逐文件密码，行格式 `匹配模式=密码`）| `--volume-size <体积|模板>`（分卷 `.001/.002...`；整档 ≤ 单卷不分卷；模板 `gmail`25MB `cd`=`vcd`700MB `cd650`650MB `fat32` `dvd`=`dvd5`4.7GB `dvd9`8.5GB `bd`=`bd25` `bd50`；下限 64KB）| `--level <0-9>`（缺省 6，0=仅存储）| `--jobs <1-64>`（缺省 min(核数,32)）| `--exclude <glob>`（可多次）| `--comment <文本|@文件>` | `--temp-dir <目录>` | `--quiet`

行为：目录以目录名为包内根；多文件平铺包根；已存在覆盖；空目录不保留；`.zpackignore`（gitignore 语义）自动生效；缺省排除 `.DS_Store`/`__MacOSX`/`Thumbs.db`/`desktop.ini`/`._*`。

输出：`{"archive":"<绝对路径>","file_count":N,"size_bytes":N}`

### 3.2 extract——解压

用途：展开任意来源的压缩包（用户发来的 rar/7z/分卷/加密包都能开）；智能落盘不污染当前目录。

```
zpack extract <归档> [--output <目录>] [--password <值>] [--password-table <文件>] [--force] [--jobs <N>]
```

读格式（魔数识别，不看扩展名）：zip（含 zip64/SFX/加密/GBK 名修复）、tar 系（gz/xz/bz2/zst）、7z、rar（含多卷）、wim、cab、iso、ar、asar、gzip/bzip2/zstd/xz/lz4/lzip 单流、brotli（.br 门控）、.Z、uuencode/xxencode、`.001` 分卷（内层任意）。

行为：缺省智能解压（单根直落 CWD、散包包一层以归档基名命名的目录）；缺省**跳过已存在**（保护已改动文件）；路径穿越/符号链接逃逸/重复条目名拒绝；校验自动。

输出：`{"output":"<绝对路径>","file_count":N,"size_bytes":N,"skipped":N}`

### 3.3 convert——归档格式互换

用途：接收方打不开某格式时转换（如 rar→zip、7z→tar.gz）。

```
zpack convert <源归档> [输出路径] [--password <值>] [--temp-dir <目录>] [--level <0-9>] [--quiet]
```

输出缺省 `<源名>.zip`。输出：`{"source":"...","archive":"...","format":"tar.gz","source_files":N,"file_count":N,"size_bytes":N}`

### 3.4 list / test / info——归档检视

用途：不落盘查看归档内容、验证完整性（下载/传输后）、读统计。

```
zpack list  <归档>   → {"format":"zip","entry_count":N,"file_count":N,"dir_count":N,"entries":[{"name":"...","size":N,...}]}
zpack test  <归档> [--password 值]
                    → {"format":"zip","tested_entries":N,"all_ok":true}；损坏=判定类失败 {"is_success":false,"data":{"format":"zip","tested_entries":N,"failed_count":N,"failures":[...]}}
                    加密条目：不给 --password = 判定失败（failures 指名「加密条目未校验（…，需要 --password）」）；给了密码则解密后逐条校验
zpack info  <归档>   → {"format":"zip","entry_count":N,"file_count":N,"dir_count":N,"total_uncompressed":N,"archive_size":N,"compression_ratio":N,"encrypted":bool}
```

### 3.5 hash——哈希计算与完整性校验

用途：算文件哈希（**md5** / sha1 / sha224 / sha256 / sha384 / sha512 / crc32，缺省 sha256）；下载后对官方哈希；生成校验清单；批量验清单。

```
zpack hash <文件...> [--algorithm <md5|sha1|sha224|sha256|sha384|sha512|crc32>]      # 缺省 sha256
zpack hash <文件> --expect <hex>          # 校验：{"is_success":bool,"is_match":bool,"hash":"<实算>","expected":"..."}；不匹配 exit 1；大小写归一（官方大写 hex 可匹配）
zpack hash <文件...> --output <清单>      # shasum 文本格式（md5sum -c / shasum -c 互操作）→ {"output":"...","algorithm":"...","file_count":N}
zpack hash --check <清单>                 # {"checked":N,"matched":N,"mismatched":[],"missing":[]}；任一不符 exit 1；# 注释行跳过；算法按哈希长度自动判定（32=md5/40=sha1/56=sha224/64=sha256/96=sha384/128=sha512/8=crc32），一份清单可混多算法
```

### 3.6 media 与 subtitle——视频处理与字幕互转

用途：视频格式转换/压缩瘦身/剪辑/拼接/旋转/变速/截图/封面、本地离线 `.m3u8` 分片合并与独立字幕/歌词文件互转。**处理任何视频任务先跑 `media info`**——返回事实（编码/尺寸/码率/旋转）+ `suggestions[]`（每项 `{kind,reason,flag}`，flag 可直接拼给 convert/compress）+ `bakeable[]`（可烤元数据）。显卡硬件编码器若在运行期失败会自动清理残留并无缝回退至 CPU 软件编码重试。

```
zpack media info <输入>
zpack media hwaccel
zpack media convert <输入|本地.m3u8> <输出.mp4|mkv|mov|webm|avi|flv|wmv|mpg|vob|ts|m2ts|3gp|3g2|ogv|swf|mp3|m4a|flac|opus|wav> [--screen <2160p|1440p|1080p|720p|480p|360p>] [--codec <h264|hevc|vp9|av1>] [--crf <0-51>] [--hwaccel <off|auto|nvenc|qsv|amf|videotoolbox|mf>] [--preset <ID>] [--bake]
zpack media hls <清单.m3u8> <输出.mp4|mkv|mov|ts> [--reencode]
    # 纯本地离线 .m3u8 合并：智能修复手机缓存旧绝对路径、解析同目录 .ts/.m4s 与本地 AES-128 密钥，默认无损 -c copy
zpack media compress <输入> [--target-size <50%|100MB|cd|dvd|...>] [--two-pass] [--hwaccel ...] [--output <输出>] [--preset <ID>] [--screen ...] [--codec ...]
    # 缺省输出=同目录 <名>.mp4
zpack media clip <输入> [输出] (--from/--start/--seconds-from <秒|HH:MM:SS> --to/--end/--seconds-to <秒|HH:MM:SS> | --frame-from <N> --frame-to <N>) [--copy] [--output <输出>]
zpack media split <输入> (--count <N> | --duration <秒> | --size <体积>) [--reencode] [--output-dir <目录>]
zpack media merge <视频1> <视频2> [...] --output <输出> [--reference <基准路径>]
zpack media mux <视频> <输出> --mode <mute|replace|bgm> [--audio <音频>] [--orig-vol <0-2>] [--bgm-vol <0-2>]
zpack media demux <视频> [--output-dir <目录>]
zpack media rotate-left | rotate-right | rotate-180 | mirror | flip <输入> <输出>
zpack media crop <输入> <输出> --x <px> --y <px> --width <px> --height <px>
zpack media delogo <输入> <输出> [--mode <delogo|blur>] [--blur-radius <1-120>] (--box <x,y,w,h[,from,to]> ... | --x <px> --y <px> --width <px> --height <px> [--from <秒>] [--to <秒>])
zpack media watermark <输入> <输出> --image <图片> [--position <bottom-right|...|x,y>] [--opacity <1-100>] [--scale <1-100>] [--margin <px>] [--from <秒>] [--to <秒>]
zpack media subtitle <输入> <输出> ([--subtitle <字幕>] [--mode <soft|burn>] | --track <序号> --mode burn | --extract [--track <序号>])
zpack media subtitle-convert <输入.srt|ass|ssa|vtt|lrc> <输出.srt|ass|vtt|lrc|txt> [--offset-ms <毫秒>]
zpack subtitle <输入.srt|ass|ssa|vtt|lrc> <输出.srt|ass|vtt|lrc|txt> [--offset-ms <毫秒>]
    # 纯 Rust 独立字幕/歌词互转：自动识别修复 UTF-8 / UTF-16 / GBK 乱码并支持时间轴整体平移
zpack media filter <输入> <输出> [--stabilize] [--pad <16:9|9:16|4:3|1:1|WxH[:color]>] [--reverse] [--deinterlace] [--denoise] [--grayscale] [--fade-in <秒>] [--fade-out <秒>] [--brightness <-1..1>] [--contrast <0..3>] [--saturation <0..3>]
zpack media metadata <输入> <输出> [--strip-all | --title ... --artist ... --album ... --year ... --genre ... --comment ... --track ... --encoder ...]
zpack media gif <输入> <输出.gif> [--fps <15>] [--width <480>] [--from <秒>] [--to <秒>]
zpack media screenshot <输入> [输出] [--time/--at <秒|HH:MM:SS> | --count <N> | --every <间隔秒> | --times <秒,...>] [--output <路径> | --output-dir <目录>] [--format <png|jpg|webp>]
zpack media speed <输入> --factor <0.1-10> [--pitch-match] --output <输出>
zpack media cover <输入> <图片> [--output <输出>]
zpack media insert-frame <输入> <图片> [输出] [--front|--back|--at <秒>] [--duration <秒>] [--output <输出>]
zpack media preset [<ID>]
```

语义：convert 尽量无损三级瀑布（`mode` 明示 `remux`=零损/`audio-only`/`full`）；compress 缺省压 50%、目标体积公式分配码率、`--preset` 平台档位（youtube/bilibili/discord/gmail…，达标自动直拷贝）；clip 帧精确左闭右开 `[from,to)`；merge 以基准视频参数为纲其余拉伸匹配；rotate 缺省零损写矩阵（mirror/flip 恒烤入）；bake 把显示元数据（旋转/SAR/HDR/VFR）物理化进像素；speed 缺省保音调；cover 写元数据缩略图；insert-frame 在开头/指定时间插入可见静帧。

统一结果：`{"mode":...,"video":{"action":"copy|encode|none","codec":"...","bitrate":N},"audio":{...},"size_bytes":N,"original_size_bytes":N,"ratio":N,"target_bytes":N,"preset":"...","already_fit":bool,"baked":[...]}`

### 3.7 audio——音频处理

用途：音频格式互转（flac→mp3、微信/QQ `.silk` 语音解码等）、大文件压码率瘦身、多轨拼接与混音、标签编辑与读元信息。

```
zpack audio convert <输入> <输出.mp3|m4a|aac|m4r|flac|wav|aiff|caf|ogg|opus|ac3|dts|wma|mp2|amr|wv> [--bitrate <Nk>] [--sample-rate <Hz>] [--mono]
zpack audio compress <输入> [--bitrate <Nk>] [--mono] [--output <输出>]
zpack audio merge <音1> <音2> [...] --output <输出> [--gap <静音秒>]
zpack audio mix <音1> <音2> [...] --output <输出> [--duration <longest|shortest|first>]
zpack audio clip <输入> [输出] --from <秒|HH:MM:SS> --to <秒|HH:MM:SS> [--output <输出>]
zpack audio split <输入> (--count <N> | --duration <秒>) [--output-dir <目录>]
zpack audio filter <输入> <输出> [--volume-db <dB>] [--loudnorm] [--denoise] [--reverse] [--echo] [--fade-in <秒>] [--fade-out <秒>] [--speed <0.25-4>] [--delay-ms <毫秒>]
zpack audio cover <输入> <封面图> [--output <输出>]
zpack audio metadata <输入> <输出> [--strip-all | --title ... --artist ... --album ... --year ... --genre ... --track ... --comment ... --encoder ...]
zpack audio info <输入>
```

compress 缺省压到原始码率 50%（下限 32k）；目标 ≥ 原始报错（转格式用 convert）。输出：`{"mode":"audio-only-output","audio":{"action":"encode","codec":"...","bitrate":N},"size_bytes":N,"original_size_bytes":N,"ratio":N,"original_bitrate":N,"bitrate":N,"sample_rate":N,"mono":bool}`

### 3.8 image——图片处理、双向实况照片、内嵌 PP-OCRv5 识字与多模式打码

用途：格式互转（含 HEIC 读写、HDR 场景图、SVG/SVGZ 矢量光栅化与转矢量 PDF、Apple ICNS 图标读写、QOI 无损读写、PSD/PSB 合成层读取、Windows EXE/DLL 高清图标提取、多帧 GIF→APNG/动态 WebP）、单步转格式并压到目标体积、精确物理尺寸（打印毫米级）、旋转镜像、文字/图片水印、调色滤镜、多图拼长图（支持锁定导出宽/高）、双向实况照片（苹果 Live Photo + 安卓 Motion Photo 提取与合成）、**单文件内嵌纯 Rust PP-OCRv5-mobile 离线识字**（默认优先内置引擎，亦支持切换系统原生 WinRT / Apple Vision / Tesseract）以及交互/自动区域打码（马赛克、高斯模糊、纯色遮盖与智能底色采样 `solid:auto`）。

```
zpack image new <输出> <尺寸> [--color <transparent|色名|#RRGGBB[AA]>] [--ppi <300>]
zpack image convert <输入> <输出.jpg|png|webp|avif|heic|bmp|tiff|gif|apng|ico|icns|qoi|tga|pcx|pdf> [--quality <1-100> | --target-size <体积> [--priority <size-first|size-only|quality-first|quality-only>]] [--keep-exif]
    # 纯 Rust 读写 ICO / ICNS / QOI / TGA / PCX、读取 SVG/SVGZ / PSD/PSB / EXE/DLL 图标；SVG 可直出矢量 .pdf；多帧 GIF 支持无损转 APNG 与动态 WebP；支持单步转格式并按 --target-size 压到目标体积
zpack image compress <输入> ([--target-size <体积>] [--priority <size-first|size-only|quality-first|quality-only>] | [--quality <1-100>]) [--keep-exif] [--output <输出>]
zpack image resize <输入> <输出> (<缩放方式> | --size <WxH[px|mm|cm|in]> [--exact]) [--ppi <N>] [--quality <1-100>] [--keep-exif]
zpack image rotate-left | rotate-right | rotate-180 | mirror | flip <输入> <输出> [--quality <N>] [--keep-exif]
zpack image crop <输入> <输出> --x <px> --y <px> --width <px> --height <px> [--quality <N>] [--keep-exif]
zpack image watermark <输入> <输出> (--image <水印图> | --text <文字>) [--position <bottom-right|top-left|center|tile|...>] [--opacity <1-100>] [--scale <1-100>] [--margin <px>] [--quality <1-100>]
zpack image filter <输入> <输出> [--grayscale] [--sepia] [--invert] [--brightness <-100..100>] [--contrast <-100..100>] [--saturation <-100..100>] [--hue <-180..180>] [--blur <0..20>] [--sharpen <0..10>] [--quality <N>] [--keep-exif]
zpack image merge <图1> <图2> [...] [输出] [--reference <基准图>] [--direction <vertical|horizontal>] [--gap <px>] [--width <px> | --height <px>] [--quality <N>]
zpack image livephoto <图片.HEIC|JPG> [--detect-only] [--output-dir <目录>]
    # 同时支持苹果同目录配对 Live Photo (.MOV/.mp4) 与安卓单文件内嵌 Motion Photo (GCamera/MotionPhoto XMP + 尾部 MP4)
zpack image livephoto-make <视频> [--cover <封面图>] [--time <抽帧秒>] [--format <android|apple|both>] [--output-dir <目录>]
zpack image ocr-detect
    # 探测单文件内嵌 PP-OCRv5 与系统原生 OCR 可用性，返回 builtin_available / system_available / engine / languages
zpack image ocr <图片> [输出.txt|打码图片] [--output <路径>] [--engine <auto|builtin|system>] [--redact <phone,email,digits|all|all-text|关键词>] [--quality <1-100>]
    # 默认优先内置纯 Rust PP-OCRv5（覆盖简繁中文/英文/数字/日文，零外置依赖）；返回 text / engine / boxes / matched_boxes
zpack image redact <输入> <输出> --box <x,y,w,h[:mosaic|blur|solid[:强度|#RRGGBB|auto]]> [--box ...] [--quality <1-100>]
    # 纯 Rust 精准区域隐私打码：mosaic（马赛克块边长）/ blur（高斯模糊半径）/ solid:#RRGGBB（纯色块）/ solid:auto（自动取框外圈中位数底色无缝遮盖）
zpack image info <输入>
```

resize 缩放方式（互斥选一）：`--mm-w/--mm-h/--cm-w/--cm-h/--inch-w/--inch-h <N>`（物理尺寸，可组合 `<W>x<H>`=双尺寸强制拉伸）| `--width/--height <px>` | `--percent <N>` | `--max <WxH>`（适配框只降不升）。

compress / convert `--target-size`（仅 jpg/webp）：`size-first`（=`size` 缺省）= 质量钉 90 缩尺寸，极限再降质兜底；`size-only` = 只缩尺寸绝不降质；`quality-first`（=`quality`）= 保像素先降质至 q50 下限再缩尺寸；`quality-only` = 只降质绝不缩分辨率；已达标直拷贝（`already_fit:true`）。

info：`{"format":"jpeg","width":N,"height":N,"size_bytes":N,"color_model":"...","orientation":N,"display_width":N,"display_height":N}`——EXIF orientation≠1 时出现 orientation/display_*；一切处理命令产出恒为观看态（EXIF 自动定向）；HEIC/HDR(EXR)/JXL 自动读取，真 HDR 自动 Reinhard 滚降转 SDR。

### 3.9 qr——离线二维码生成、矩阵编码、多图多码解码与 A4 拼版 PDF

用途：纯 Rust 零依赖离线二维码引擎（`qrcode` + `rqrr` + `lopdf`），支持手动锁定码版本（V1–V40）、容错等级（L/M/Q/H）、矢量 SVG/PDF 与光栅图导出、单图多码四顶点定位批量解码，以及多码 A4 拼版打印 PDF。

```
zpack qr encode <内容> <输出.png|svg|pdf|jpg|webp> [--ec <L|M|Q|H>] [--version <1-40>] [--margin <0-12>] [--size <64-4096>] [--fg <#HEX>] [--bg <#HEX|transparent>] [--dot <square|rounded|dots|diamond>] [--quality <1-100>]
zpack qr matrix <内容...> [--ec <L|M|Q|H>] [--version <1-40>] [--batch]
    # 输出纯布尔矩阵与版本/容错 JSON（供前端或脚本二次美化渲染）
zpack qr decode <图片1> [图片2...]
    # 离线批量识别单图或多图内的全部二维码，返回每枚二维码文本、版本号与四角像素坐标
zpack qr sheet <图片1> [图片2...] <输出.pdf> [--cols <1-8>] [--rows <1-12>] [--cut-lines] [--fit-page]
    # 将多张二维码图片排版为 A4 矢量拼版打印 PDF（可选裁剪参考线）
```

### 3.10 pdf——PDF 页面操作、内嵌原图提取与扫描件 PP-OCRv5 识字

用途：多份 PDF 合一、抽页、拆分、重排、旋转、镜像、扫描件页面尺寸统一（A4 化）、无损提取内嵌原图、提取纯文本（扫描图片页支持默认内置 PP-OCRv5 离线识字）；动 resize 前先 `info --all-pages` 体检（逐页尺寸 + `text` 文字页标注）。

```
zpack pdf merge <1.pdf> <2.pdf> [...] <输出.pdf>
zpack pdf extract <输入> --pages <页码规格> [--output <输出>]      # 缺省 <名>-extract.pdf
zpack pdf split <输入> [--every <每份页数,默认1>] [--output-dir <目录>]
zpack pdf reorder <输入> --pages <页序规格> [--output <输出>]      # 保序重排/删页（如 3,1,2）；缺省 <名>-reordered.pdf
zpack pdf rotate-left | rotate-right | rotate-180 | mirror <输入> [--pages <页码规格>] [--output <输出>]
zpack pdf resize <输入> --size <纸型|自定义> [--pages <页码规格>] [--force] [--output <输出>]
zpack pdf from-images <图1> [图2...] [--output <输出.pdf>] [--size <auto|a4|a4l|letter>] [--margin <mm>] [--quality <1-100>]
zpack pdf extract-image <输入.pdf> [输出目录] [--output-dir <目录>] [--min-size <5KB> | --min-kb <5>] [--keep-duplicates] [--password <密码>]
    # 无损提取 PDF 内嵌原图：JPEG/JP2 原字节直出，Flate/索引/CMYK/二值位图自动合并 SMask 透明通道导出无损 PNG；支持最小体积过滤与 SHA-256 去重
zpack pdf compress <输入> [--quality <1-100>] [--no-reencode] [--output <输出>]
zpack pdf encrypt <输入> --user-password <密码> [--owner-password <密码>] [--output <输出>]
zpack pdf decrypt <输入> --password <密码> [--output <输出>]
zpack pdf to-text <输入> [--pages <页码规格>] [--ocr] [--ocr-engine <auto|builtin|system>] [--preview | --output <输出.txt>]
    # 扫描图片页默认优先内置 PP-OCRv5 离线识字（支持多层 Form XObject 嵌套与组合滤镜）；返回 ocr_pages 与 ocr_engine
zpack pdf info <输入> [--all-pages]
```

resize `--size` 取值：纸型 `a0`-`a10`/B 系/`letter`/`legal`/`ledger`（尾缀 `L`/`P` 强制横/竖）| `210x297mm` | `8.5x11in` | `595x842`（pt）。语义：内容按页缩放（横页 best-fit 保横）；**文字页默认拒绝并点名页码**——`--pages` 圈住图片页避开或 `--force` 放行。rotate 为 `/Rotate` 元数据零损、增量叠加；mirror 为观看态左右镜像（CTM 矩阵无损包裹）。

info：`{"page_count":N,"width_pt":N,"height_pt":N,"width_mm":N,"height_mm":N,"size_bytes":N,"rotation":N,"text_based":bool}`；`--all-pages` 另加 `"pages":[{"page":N,"width_pt":N,"height_pt":N,"rotation":N,"text":bool,"width_px":N,"height_px":N}]`（图片页带主光栅图 `width_px`/`height_px`，文字页只含 `text:true`）。

### 3.11 office 与 font——轻量办公文档、原图提取、OFD 发票与纯 Rust 字体全链路

用途：旧版 Office/WPS 转现代格式（含带宏/模板 `.docm/.dotx/.xlsm/.xltx/.pptm/.ppsx` 纯 Rust 宏剥离规范化）；中国电子发票/公文 `.ofd` 纯 Rust 矢量转 PDF（保留矢量线条、印章与可复制中文文本）或提取文本；零套件纯 Rust 表格互转与 Word/HTML 表格抽取；文档结构化提取 Markdown/TXT/HTML；**Office/PDF 内嵌原图无损提取**（含旧版 `.doc/.wps/.xls/.et/.ppt/.dps` 内存直提）；**纯 Rust 字体工具链**（`woff2-rs` 全向 WOFF2 互转 + Google Fontations `skera` 子集化与自动 `@font-face` CSS + 对齐 `cn-font-split` 的 70KB 词频网页分包 + `.ttc/.otc` 拆包与 `--face` 单字重直选）；以及可选借本机 Office/WPS/LibreOffice 后台高保真导出 PDF。

```
zpack office detect
zpack office to-pdf <输入> <输出.pdf> [--engine-priority <msoffice,wps,libreoffice>]
    # 输入为 .ofd 时直接走内置纯 Rust OFD 矢量与印章引擎（零外部套件依赖）；其余格式按优先级调用本机套件
zpack office convert <输入> <输出.docx|xlsx|pptx> [--try-msoffice | --try-wps | --try-libreoffice | --engine-priority ...]
    # 支持 .doc/.wps/.docm/.dotx/.dotm → .docx；.xls/.et/.xlsm/.xltx/.xltm → .xlsx；.ppt/.dps/.pptm/.ppsx/.potx → .pptx
zpack office clean <输入.docx|docm|xlsx|xlsm|pptx|pptm> <输出>
    # 纯 Rust 剥离 OOXML VBA 宏脚本与外部关系，生成安全标准文档
zpack office sheet <输入> <输出.xlsx|ods|csv|tsv|json|md|html> [--sheet <工作表名|序号>] [--no-bom] [--array]
    # 纯 Rust 表格互转（XLSX/XLS/ET/ODS/CSV/TSV/JSON/MD）及从 DOCX/DOC/WPS/HTML 抽取表格，完整保留前导零编码与日期序列
zpack office extract <输入.docx|doc|wps|pptx|ppt|dps|odt|odp|xlsx|xls|ods> <输出.md|txt|html>
    # 纯 Rust 零依赖提取文档、演示稿与工作表的结构化 Markdown / 纯文本 / HTML
zpack office extract-image <输入.pdf|docx|xlsx|pptx|doc|wps|xls|et|ppt|dps|odt|ods|odp|ofd> [输出目录] [--output-dir <目录>] [--min-size <5KB> | --min-kb <5>] [--keep-duplicates] [--password <PDF密码>]
    # 纯 Rust 无损提取内嵌原图（旧版 .doc/.wps/.xls/.et/.ppt/.dps 直调内置 office_oxide 内存读取 BLIP，无需落盘转新版；自动过滤小图标噪声并按 SHA-256 去重）
zpack office ofd <输入.ofd> <输出.pdf|txt>

zpack font info <输入.ttf|otf|woff|woff2|ttc|otc>
    # 探测字体家族、字重/可变轴范围、轮廓类型、字符/字形数；.ttc/.otc 同时列出全部子字体 faces[]
zpack font convert <输入> <输出.woff2|woff|ttf|otf> [--face <0>] [--quality <0-11>]
zpack font unpack <输入.ttc|otc> <输出目录>
zpack font <输入> <输出文件或目录> [--face <0>] [--quality <0-11>]    # 简写，兼容旧语法
    # 纯 Rust 全向无损互转（TTF/OTF ↔ WOFF/WOFF2，支持可变字体与 CFF/CFF2），以及 .ttc/.otc 拆包或 --face 直转单字重
zpack font subset <输入.ttf|otf|woff|woff2|ttc|otc> <输出.woff2|woff|ttf|otf> [--face <0>] [--text "文字"] [--text-file <文件>] [--preset <digits|ascii|latin|cjk-punct|cjk-common|zh-sc|zh-tc>] [--unicode <U+0020-007E>] [--css [输出.css]] [--family <字体名>] [--display <swap|block|fallback|optional|auto>] [--no-local] [--minify-css] [--no-layout] [--quality <0-11>]
    # 基于 Google Fontations skera 纯 Rust 子集化（支持 TTF/OTF CFF/可变字体与 GSUB/GPOS 排版特性保留），自动生成 @font-face CSS 与压缩 unicode-range
zpack font split <输入.ttf|otf|woff|woff2|ttc|otc> <输出目录> [--face <0>] [--chunk-size-kb <70> | --chunk-size <字符数>] [--format <woff2|woff|ttf|otf>] [--naming <hash|index>] [--css <result.css>] [--family <字体名>] [--display <swap>] [--no-local] [--no-language-areas] [--no-reduce-min] [--minify-css] [--no-layout] [--quality <0-11>]
    # 对齐 cn-font-split 的 Web 字体按需分包：多语言+中文字频分桶、70KB 两点幂律体积标定、立方根渐进首屏小包、碎片合并、多线程并行输出与倒序 result.css
```

### 3.12 ebook 与 rename——免 Calibre 电子书/漫画与批量重命名

```
zpack ebook detect
zpack ebook convert <输入> <输出> [--title <书名>] [--author <作者>]
    # 内置纯 Rust 零依赖读取：epub / mobi / azw / azw3 (KF8) / fb2 / fbz / cbz / cbr / cb7 / cbt / txt / md / html（自动识别 UTF-8/UTF-16/GBK）
    # 内置纯 Rust 零依赖写出：epub / fb2 / cbz / pdf（漫画与图集直出）/ txt / md / html；装有 Calibre 时额外支持写出 mobi / azw3 及读取 rtf
zpack rename <文件...> [--find <文本> --replace <文本> [--regex]] [--prefix <前缀>] [--suffix <后缀>] [--case <lower|upper|title>] [--ext <扩展名>] [--number <prefix|suffix|replace> --number-start <1> --number-width <3>] [--date <prefix|suffix> [--exif-date] [--date-format <YYYYMMDD|YYYY-MM-DD|YYYY_MM_DD>]] [--dry-run]
zpack rename --undo-pair "<原路径>=><现路径>" ...
```

### 3.13 ffmpeg——原版 ffmpeg 全量透传

用途：zpack 未封装的长尾需求（特殊滤镜、滤镜链、协议源、设备采集、调试）——透传即得 ffmpeg 全部能力，无需等封装。

```
zpack ffmpeg <原版任意参数...>
```

stdout/stderr/退出码=ffmpeg 原生语义（stdout 可为二进制 `pipe:` 流）；stdin 直通。

### 3.14 编码——base64 与加密

用途：Base64 编解码（内嵌数据、传输安全编码）；RSA 密钥对生成与公钥加解密（小文件/密钥交换）；随机密码与 UUID 生成。

```
zpack base64 encode|decode <输入> [--output <路径>]   # 无 --output=stdout 纯文本/原始字节（二进制安全）
zpack crypto genkey [--bits 2048] [--output <前缀>]   # RSA 密钥对（输出 .pub/.pem + b64 形态）
zpack crypto encrypt|decrypt <输入> [--output <路径>] # 公钥加密/私钥解密；无 --output=stdout 纯文本
zpack crypto password [--length 16] [--count 1] [--lower true|false] [--upper …] [--digit …] [--symbol …] [--charset <字符集>]
zpack crypto uuid [--count 1] [--upper] [--no-dash]
```

- `crypto password`：stdout 纯文本，每行一个密码（共 `--count` 个，1-100）。`--length` 4-128（字符数）。四个字符类缺省全开；启用的类各保底 1 个字符再随机填充。`--charset` 追加自定义字符集（同样保底 1 个字符；可含非 ASCII 字符）。四类全关且无 `--charset` → 失败。
- `crypto uuid`：stdout 纯文本，每行一个 UUID v4（共 `--count` 个）。

### 3.15 json——消费 JSON 结果（零依赖）

用途：提取 zpack 结果字段、判定成败——替代 python3 -c / jq，单二进制闭环。

```
zpack json get <字段路径>    # stdin 读 JSON，值裸打印（stdout 纯文本）；复合值=紧凑 JSON
zpack json ok                # stdin 读信封 JSON，is_success → exit 0/1
```

字段路径：点分段 + 数字段=数组下标（`data.entries.0.name`）。

### 3.16 burn——光盘镜像与刻录

用途：枚举刻录机与盘片容量、现成镜像烧录、目录/多文件进程内构筑 ISO9660+Joliet+Rock Ridge（>4GiB 自动 UDF 1.50 桥接）镜像直刻、多区段续刻与可擦写光盘整盘擦除重烧（macOS 原生 DiscRecording、Linux `xorriso`、Windows 原生 IMAPI2 COM，全平台零外置依赖）。

```
zpack burn devices
    # 枚举刻录机与介质：{"devices":[{"index":0,"path":"...","vendor":"...","product":"...","media":"DVD+RW","status":"appendable","total_bytes":N,"used_bytes":N,"free_bytes":N}]}（空字段不出；无光驱返回空数组）
zpack burn <镜像.iso> [--device <0>] [--speed <倍速>] [--close] [--blank] [--no-eject]
zpack burn <目录|文件...> [--device <0>] [--speed <倍速>] [--volid <卷标>] [--mode <multi|mastered>] [--on-conflict <rename|skip|overwrite|fail>] [--close] [--blank] [--no-eject] [--temp-dir <目录>]
```

语义：
- 默认 `--mode multi`（多区段可追加，跨 Windows / macOS / 麒麟 Linux 通用）；`--close` 或 `--mode mastered` 烧完封盘定稿。
- 多区段追加遇到与原盘同名文件时，由 `--on-conflict <rename|skip|overwrite|fail>` 控制（改名保留 / 跳过新文件 / 新区段目录表覆盖隐藏旧文件 / 立即报错中止；注意一次性刻录盘覆盖或隐藏旧文件不会释放旧区段已占用的物理扇区）。
- 可擦写光盘（`CD-RW` / `DVD-RW` / `DVD+RW` / `DVD-RAM` / `BD-RE`）加 `--blank` 执行整盘擦除或全盘覆写，真正释放全部空间。
- Windows 资源管理器「类似于 U 盘」（Live File System 纯 UDF 包写入）格式化的光盘不支持跨系统多区段追加；若为可擦写盘可加 `--blank` 整盘重刻。`.iso/.img/.bin` 只能单独烧录一个，不能与普通文件混排。

### 3.17 suggest——按选中路径智能推荐操作

用途：桌面端万能入口与系统右键菜单（macOS FinderSync / Windows Explorer）共用的规则与魔数嗅探引擎——传入一个或多个文件/文件夹路径，返回类型归类与三组可执行动作（主推荐 `primary`、更多工具 `more`、通用操作 `universal`）。

```
zpack suggest <路径...> [--no-probe]
zpack suggest --no-probe -- -以连字符开头的文件.pdf
```

输出：`{"kind_label":"...","headline":"...","items":[{"path":"...","is_dir":bool,"exists":bool,"kind":"archive|pdf|image|video|audio|office|font|ebook|subtitle|...","kind_name":"...","detected_by_magic":bool}],"primary":[动作...],"more":[动作...],"universal":[动作...]}`。每条动作含 `page_id`（GUI 目标页 ID）、`title`、`description`、`mode`（`"direct"` 可直跑 `cli_args`；`"open"` 需打开界面交互）及可选 `cli_args`。

### 3.18 杂项

```
zpack bench [--size <MB>] [--temp-dir <目录>]   # 本机压缩/解压性能基准
zpack skill [--install [目录]]                  # 本手册输出到 stdout 或安装/刷新到 ~/.agents/skills、~/.claude/skills
```

## 4. 调用范式（零依赖——json 子命令消费，不用 python3/jq）

```bash
# 捕获结果（stderr 进度丢弃）
result=$(zpack compress 目录/ --output out.zip 2>/dev/null)

# 成败判定（is_success → 退出码）
echo "$result" | zpack json ok && echo 成功 || echo 失败

# 字段提取
archive=$(echo "$result" | zpack json get data.archive)
count=$(echo "$result" | zpack json get data.file_count)

# 管道直取（边看进度边拿字段）
zpack extract big.zip 2>&1 | tee /dev/stderr | zpack json get data.output

# CI 只看退出码
zpack compress 目录/ --output out.zip > /dev/null 2>&1 && echo OK || echo FAIL

# 判定类
zpack hash 文件.iso --expect <官方哈希> && echo 完整 || echo 损坏
```
