#!/usr/bin/env bash
# zpack 媒体功能验收门禁：前置系统 ffmpeg（夹具生成与产物校验）+ 被测的 zpack 带媒体引擎。
# 与 verify.sh 分离：媒体门禁需要 libav 静态产线，纯构建下跳过。
set -u

NEW_CLI="${ZPACK_BIN:-$(cd "$(dirname "$0")/.." && pwd)/bin/zpack}"   # ZPACK_BIN 可覆盖被测二进制

PASS_COUNT=0
FAIL_COUNT=0
report_pass() { PASS_COUNT=$((PASS_COUNT + 1)); }
report_fail() {
  FAIL_COUNT=$((FAIL_COUNT + 1))
  echo "✗ $1"
  echo "    期望: [$2]"
  echo "    实际: [$3]"
}
assert_equal() {
  if [ "$2" = "$3" ]; then report_pass; else report_fail "$1" "$2" "$3"; fi
}

# 环境检查：被测 zpack 必须含媒体引擎
probe_out=$("$NEW_CLI" media convert /dev/null /tmp/x.mp4 2>&1)
if echo "$probe_out" | grep -q "完整版"; then
  echo "⛔ 被测 zpack 缺少媒体引擎——请先跑 build_cli/mac/build.sh 铸完整版"
  exit 1
fi
if ! command -v ffmpeg >/dev/null; then
  echo "⛔ 需要 ffmpeg 生成夹具与校验产物"
  exit 1
fi

WORK="/tmp/zpack-verify-media-$$"
mkdir -p "$WORK"
ffmpeg -y -v error -f lavfi -i "testsrc2=size=1280x720:rate=30:duration=6" -f lavfi -i "sine=frequency=440:duration=6" -c:v libx264 -preset fast -b:v 4M -c:a aac -b:a 128k "$WORK/src.mp4"
ffmpeg -y -v error -f lavfi -i "sine=frequency=440:duration=5" -c:a aac -b:a 256k "$WORK/audio-src.m4a"
SRC_SIZE=$(stat -f%z "$WORK/src.mp4")

# ── convert：remux（mp4→mkv 零重编）──
out=$("$NEW_CLI" media convert "$WORK/src.mp4" "$WORK/remux.mkv" 2>/dev/null); exit_code=$?
assert_equal "remux exit" 0 "$exit_code"
if echo "$out" | grep -q '"mode":"remux"' && echo "$out" | grep -q '"action":"copy"'; then report_pass; else report_fail "remux 模式字段" "mode=remux+copy" "$out"; fi
mkv_video=$(ffprobe -v error -select_streams v:0 -show_entries stream=codec_name -of default=noprint_wrappers=1:nokey=1 "$WORK/remux.mkv")
assert_equal "remux 视频流保留 h264" "h264" "$mkv_video"
# remux 体积应与源接近（±5%）
mkv_size=$(stat -f%z "$WORK/remux.mkv")
if [ "$mkv_size" -gt $((SRC_SIZE * 95 / 100)) ]; then report_pass; else report_fail "remux 体积近源" ">$((SRC_SIZE * 95 / 100))" "$mkv_size"; fi

# ── convert：音频容器抽取（mp4→mp3，编码路径）──
out=$("$NEW_CLI" media convert "$WORK/src.mp4" "$WORK/out.mp3" 2>/dev/null); exit_code=$?
assert_equal "mp3 抽取 exit" 0 "$exit_code"
mp3_codec=$(ffprobe -v error -show_entries stream=codec_name -of default=noprint_wrappers=1:nokey=1 "$WORK/out.mp3")
assert_equal "mp3 编码正确" "mp3" "$mp3_codec"
ffmpeg -v error -i "$WORK/out.mp3" -f null - 2>&1 && report_pass || report_fail "mp3 全解码" "无损" "失败"

# ── convert：webm 全编（vp9+opus）──
out=$("$NEW_CLI" media convert "$WORK/src.mp4" "$WORK/out.webm" 2>/dev/null); exit_code=$?
assert_equal "webm 全编 exit" 0 "$exit_code"
if echo "$out" | grep -q '"mode":"full"' && echo "$out" | grep -q 'vp9'; then report_pass; else report_fail "webm 模式字段" "full+vp9" "$out"; fi

# ── compress：目标 40%（目标码率公式）──
out=$("$NEW_CLI" media compress "$WORK/src.mp4" --target-size 40% --output "$WORK/compressed.mp4" 2>/dev/null); exit_code=$?
assert_equal "compress exit" 0 "$exit_code"
comp_size=$(stat -f%z "$WORK/compressed.mp4")
if [ "$comp_size" -gt $((SRC_SIZE * 20 / 100)) ] && [ "$comp_size" -lt $((SRC_SIZE * 60 / 100)) ]; then report_pass; else report_fail "compress 40% 落区间(20-60%)" "区间内" "$comp_size/$SRC_SIZE"; fi
ffmpeg -v error -i "$WORK/compressed.mp4" -f null - 2>&1 && report_pass || report_fail "compress 产物全解码" "无损" "失败"

# ── compress：低于下限被拒 ──
out=$("$NEW_CLI" media compress "$WORK/src.mp4" --target-size 1KB --output "$WORK/too-small.mp4" 2>/dev/null); exit_code=$?
assert_equal "低于下限 exit" 1 "$exit_code"
if echo "$out" | grep -q '下限'; then report_pass; else report_fail "下限报错文案" "含下限" "$out"; fi

# ── compress：纯音频 ──
out=$("$NEW_CLI" media compress "$WORK/audio-src.m4a" --target-size 32KB --output "$WORK/audio.mp3" 2>/dev/null); exit_code=$?
assert_equal "纯音频压缩 exit" 0 "$exit_code"
audio_size=$(stat -f%z "$WORK/audio.mp3")
if [ "$audio_size" -gt 16000 ] && [ "$audio_size" -lt 48000 ]; then report_pass; else report_fail "纯音频 32KB 落区间" "16-48KB" "$audio_size"; fi

# ── 预设 ──
out=$("$NEW_CLI" media preset 2>/dev/null); exit_code=$?
assert_equal "preset 列表 exit" 0 "$exit_code"
if echo "$out" | grep -q '"youtube"' && echo "$out" | grep -q '"discord"'; then report_pass; else report_fail "preset 列表内容" "含 youtube/discord" "$out"; fi
out=$("$NEW_CLI" media preset youtube 2>/dev/null)
if echo "$out" | grep -q '"width":1920'; then report_pass; else report_fail "preset 详情字段" "width=1920" "$out"; fi
"$NEW_CLI" media preset nosuch >/dev/null 2>&1; assert_equal "preset 未知 exit" 1 "$?"

# 预设转换：4K 源 → youtube 档（强制重编 + 降档 1080p + 8Mbps）
ffmpeg -y -v error -f lavfi -i "testsrc2=size=3840x2160:rate=30:duration=3" -c:v libx264 -preset ultrafast -b:v 20M -an "$WORK/src4k.mp4"
out=$("$NEW_CLI" media convert "$WORK/src4k.mp4" "$WORK/yt.mp4" --preset youtube 2>/dev/null); exit_code=$?
assert_equal "preset youtube 转换 exit" 0 "$exit_code"
yt_dims=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$WORK/yt.mp4")
assert_equal "youtube 预设降档 1080p" "1920,1080" "$yt_dims"

# 预设压缩：discord 25MB 上限
out=$("$NEW_CLI" media compress "$WORK/src4k.mp4" --preset discord --output "$WORK/dc.mp4" 2>/dev/null); exit_code=$?
assert_equal "preset discord 压缩 exit" 0 "$exit_code"
dc_size=$(stat -f%z "$WORK/dc.mp4")
if [ "$dc_size" -le 25000000 ]; then report_pass; else report_fail "discord ≤25MB" "≤25000000" "$dc_size"; fi
# 已达标 → 直拷贝 + already_fit
ffmpeg -y -v error -f lavfi -i "testsrc2=size=640x360:rate=24:duration=2" -c:v libx264 -preset ultrafast -b:v 500k "$WORK/tiny.mp4"
out=$("$NEW_CLI" media compress "$WORK/tiny.mp4" --preset discord --output "$WORK/fit.mp4" 2>/dev/null)
if echo "$out" | grep -q '"already_fit":true' && echo "$out" | grep -q '"mode":"remux"'; then report_pass; else report_fail "已达标直拷贝" "already_fit+remux" "$out"; fi

# ── 源已达标：`--target-size` 与预设压缩同一个口径（2026-12-10 起）──
# 不比目标大、又没点名要缩放 / 换码 → 直拷贝不重编。此前只有预设路径这么判，裸目标照公式重编：
# 一部小片子选 25MB 会被「压」大——按目标算出的码率远高于源
out=$("$NEW_CLI" media compress "$WORK/tiny.mp4" --target-size 25MB --output "$WORK/fit-target.mp4" 2>/dev/null); exit_code=$?
assert_equal "已达标 --target-size exit" 0 "$exit_code"
if echo "$out" | grep -q '"already_fit":true' && echo "$out" | grep -q '"mode":"remux"' && echo "$out" | grep -q '"action":"copy"'; then report_pass; else report_fail "已达标直拷贝（--target-size）" "already_fit+remux+copy" "$out"; fi
fit_size=$(stat -f%z "$WORK/fit-target.mp4")
tiny_size=$(stat -f%z "$WORK/tiny.mp4")
if [ "$fit_size" -le "$tiny_size" ]; then report_pass; else report_fail "已达标产物不比源大" "≤$tiny_size" "$fit_size"; fi
# 点名了换码才重编：视频码率封顶在源码率（不按目标算——那会写出一个更大的文件），产物真是换了码
tiny_out=$("$NEW_CLI" media info "$WORK/tiny.mp4" 2>/dev/null)
tiny_rate=$(echo "$tiny_out" | sed -n 's/.*"video":{"codec":"h264","bitrate":\([0-9]*\).*/\1/p')
out=$("$NEW_CLI" media compress "$WORK/tiny.mp4" --target-size 25MB --codec hevc --output "$WORK/fit-hevc.mp4" 2>/dev/null); exit_code=$?
assert_equal "已达标 + 换码 exit" 0 "$exit_code"
hevc_rate=$(echo "$out" | sed -n 's/.*"video":{"action":"encode","codec":"hevc","bitrate":\([0-9]*\)}.*/\1/p')
if [ -n "$tiny_rate" ] && [ "$tiny_rate" = "$hevc_rate" ]; then report_pass; else report_fail "已达标 + 换码的码率封顶在源码率" "$tiny_rate" "$hevc_rate"; fi
if echo "$out" | grep -q '"already_fit":false'; then report_pass; else report_fail "已达标 + 换码不标 already_fit" "already_fit:false" "$out"; fi
fit_hevc=$(ffprobe -v error -select_streams v:0 -show_entries stream=codec_name -of default=noprint_wrappers=1:nokey=1 "$WORK/fit-hevc.mp4")
assert_equal "已达标 + 换码产物真是 hevc" "hevc" "$fit_hevc"
# 预设配 --codec：换码生效（此前这个旗标在预设路径上被静默忽略）；与容器不兼容照报错
out=$("$NEW_CLI" media convert "$WORK/src.mp4" "$WORK/preset-hevc.mp4" --preset youtube --codec hevc 2>/dev/null); exit_code=$?
assert_equal "preset + codec 转换 exit" 0 "$exit_code"
preset_hevc=$(ffprobe -v error -select_streams v:0 -show_entries stream=codec_name -of default=noprint_wrappers=1:nokey=1 "$WORK/preset-hevc.mp4")
assert_equal "preset 配 --codec 换码生效" "hevc" "$preset_hevc"
out=$("$NEW_CLI" media convert "$WORK/src.mp4" "$WORK/y.mp4" --preset youtube --codec vp9 2>/dev/null)
if echo "$out" | grep -q '不兼容'; then report_pass; else report_fail "preset 配不兼容的 --codec" "含不兼容" "$out"; fi

# ── media info：体检 + 建议 ──
out=$("$NEW_CLI" media info "$WORK/src4k.mp4" 2>/dev/null); exit_code=$?
assert_equal "info exit" 0 "$exit_code"
if echo "$out" | grep -q '"codec":"h264"' && echo "$out" | grep -q '"fps":30'; then report_pass; else report_fail "info 事实字段" "codec+fps" "$out"; fi
if echo "$out" | grep -q '"kind":"resolution"' && echo "$out" | grep -q '"kind":"codec-generation"'; then report_pass; else report_fail "info 4K 建议两条" "resolution+codec-generation" "$out"; fi
out=$("$NEW_CLI" media info "$WORK/audio-src.m4a" 2>/dev/null)
if echo "$out" | grep -q '"audio"'; then report_pass; else report_fail "info 纯音频" "audio 字段" "$out"; fi
"$NEW_CLI" media info 不存在.mp4 >/dev/null 2>&1; assert_equal "info 不存在 exit" 1 "$?"
"$NEW_CLI" media info >/dev/null 2>&1; assert_equal "info 缺参数 exit" 1 "$?"

# ── 正交指令：--screen / --codec（suggestions[].flag 的落地闭环）──
out=$("$NEW_CLI" media convert "$WORK/src4k.mp4" "$WORK/screen.mp4" --screen 1080p 2>/dev/null); exit_code=$?
assert_equal "screen 1080p exit" 0 "$exit_code"
sc_dims=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$WORK/screen.mp4")
assert_equal "screen 降档 1080p" "1920,1080" "$sc_dims"
out=$("$NEW_CLI" media convert "$WORK/src.mp4" "$WORK/hevc.mp4" --codec hevc 2>/dev/null); exit_code=$?
assert_equal "codec hevc exit" 0 "$exit_code"
hevc_codec=$(ffprobe -v error -select_streams v:0 -show_entries stream=codec_name -of default=noprint_wrappers=1:nokey=1 "$WORK/hevc.mp4")
assert_equal "codec 换码 hevc" "hevc" "$hevc_codec"
# 组合：4K → 1080p + hevc
"$NEW_CLI" media compress "$WORK/src4k.mp4" --target-size 8MB --screen 1080p --codec hevc --output "$WORK/combo.mp4" >/dev/null 2>&1
assert_equal "screen+codec 组合 exit" 0 "$?"
combo=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,codec_name -of csv=p=0 "$WORK/combo.mp4" 2>/dev/null)
if echo "$combo" | grep -q "1920" && echo "$combo" | grep -q "hevc"; then report_pass; else report_fail "组合 1080p+hevc" "1920+hevc" "$combo"; fi
# 退化
"$NEW_CLI" media convert "$WORK/src.mp4" "$WORK/y.mp4" --screen 1080i >/dev/null 2>&1; assert_equal "screen 非法 exit" 1 "$?"
"$NEW_CLI" media convert "$WORK/src.mp4" "$WORK/y.mp4" --codec mpeg2 >/dev/null 2>&1; assert_equal "codec 非法 exit" 1 "$?"
out=$("$NEW_CLI" media convert "$WORK/src.mp4" "$WORK/y.webm" --codec h264 2>/dev/null)
if echo "$out" | grep -q '不兼容'; then report_pass; else report_fail "容器不兼容文案" "含不兼容" "$out"; fi
"$NEW_CLI" media convert "$WORK/src.mp4" "$WORK/y.mp4" --screen 720p --preset youtube >/dev/null 2>&1; assert_equal "screen+preset 互斥 exit" 1 "$?"

# ── 旋转烤入（display-matrix 侧数据）+ 字幕保轨 ──
ffmpeg -y -v error -display_rotation 90 -i "$WORK/src.mp4" -c copy "$WORK/rot90.mp4"
out=$("$NEW_CLI" media info "$WORK/rot90.mp4" 2>/dev/null)
if echo "$out" | grep -q '"rotation":'; then report_pass; else report_fail "info 读到侧数据旋转" "rotation 字段" "$out"; fi
# remux：矩阵零损保留（v2：旋转不再否决直拷）
"$NEW_CLI" media convert "$WORK/rot90.mp4" "$WORK/rot-mkv.mkv" >/dev/null 2>&1
rot_mode=$("$NEW_CLI" media convert "$WORK/rot90.mp4" "$WORK/rot-mkv2.mkv" 2>/dev/null | grep -o '"mode":"[a-z-]*"')
assert_equal "旋转 remux 模式" '"mode":"remux"' "$rot_mode"
rot_kept=$(ffprobe -v error -select_streams v:0 -show_entries side_data=rotation -of default=noprint_wrappers=1 "$WORK/rot-mkv2.mkv" 2>/dev/null | head -1)
assert_equal "remux 保 display-matrix" "rotation=90" "$rot_kept"
# 重编：transpose 烤入（宽高对调 + 侧数据消失）
"$NEW_CLI" media convert "$WORK/rot90.mp4" "$WORK/rot-baked.mp4" --codec hevc >/dev/null 2>&1
rot_dims=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$WORK/rot-baked.mp4")
assert_equal "烤入后宽高对调" "720,1280" "$rot_dims"
rot_sd=$(ffprobe -v error -select_streams v:0 -show_entries side_data=rotation -of default=noprint_wrappers=1 "$WORK/rot-baked.mp4" 2>/dev/null | wc -l | tr -d ' ')
assert_equal "烤入后侧数据消失" "0" "$rot_sd"
ffmpeg -v error -i "$WORK/rot-baked.mp4" -f null - 2>&1 && report_pass || report_fail "烤入产物全解码" "无损" "失败"
# 字幕：mkv(srt) remux 保轨；→mp4 文本字幕转 mov_text 保轨（视频音频照旧直拷），内容能原样读回；
# 容器根本放不下字幕的（纯音频容器）丢弃必告警。
# 2026-12-10 Rust 换栈起的行为：Go 版这里是「丢弃 + 告警」（已知局限 v2 文本字幕互转未做），
# 拿 Go 二进制跑本门禁时下面两条 mp4 断言不过，属预期
printf '1\n00:00:00,000 --> 00:00:05,000\n字幕测试\n' > "$WORK/sub.srt"
ffmpeg -y -v error -i "$WORK/src.mp4" -i "$WORK/sub.srt" -map 0 -map 1 -c copy -c:s srt "$WORK/subbed.mkv"
"$NEW_CLI" media convert "$WORK/subbed.mkv" "$WORK/subbed-out.mkv" >/dev/null 2>&1
sub_kept=$(ffprobe -v error -select_streams s -show_entries stream=codec_name -of default=noprint_wrappers=1:nokey=1 "$WORK/subbed-out.mkv" 2>/dev/null)
assert_equal "mkv remux 字幕保轨" "subrip" "$sub_kept"
"$NEW_CLI" media convert "$WORK/subbed.mkv" "$WORK/subbed.mp4" >/dev/null 2>"$WORK/subbed.log"
sub_mp4=$(ffprobe -v error -select_streams s -show_entries stream=codec_name -of default=noprint_wrappers=1:nokey=1 "$WORK/subbed.mp4" 2>/dev/null)
assert_equal "mp4 文本字幕转 mov_text" "mov_text" "$sub_mp4"
assert_equal "文本字幕进 mp4 不丢弃" "0" "$(grep -c "跳过字幕流" "$WORK/subbed.log")"
sub_text=$(ffmpeg -v error -i "$WORK/subbed.mp4" -map 0:s:0 -f srt - 2>/dev/null | grep -c "字幕测试")
assert_equal "mp4 字幕内容读回" "1" "$sub_text"
sub_warn=$("$NEW_CLI" media convert "$WORK/subbed.mkv" "$WORK/subbed.mp3" 2>&1 | grep -c "跳过字幕流")
assert_equal "纯音频容器丢字幕告警" "1" "$sub_warn"
sub_gone=$(ffprobe -v error -select_streams s -show_entries stream=index -of csv=p=0 "$WORK/subbed.mp3" 2>/dev/null | grep -c .)
assert_equal "纯音频容器无字幕流" "0" "$sub_gone"

# ── 几何变换命令（rotate-left/right/180 + mirror）──
out=$("$NEW_CLI" media rotate-right "$WORK/src.mp4" "$WORK/rr.mp4" 2>/dev/null); exit_code=$?
assert_equal "rotate-right 零损 exit" 0 "$exit_code"
if echo "$out" | grep -q '"mode":"transform-matrix"'; then report_pass; else report_fail "rotate-right 模式" "transform-matrix" "$out"; fi
rr_rot=$(ffprobe -v error -select_streams v:0 -show_entries side_data=rotation -of default=noprint_wrappers=1 "$WORK/rr.mp4" 2>/dev/null | head -1)
if [ -n "$rr_rot" ]; then report_pass; else report_fail "矩阵已写入" "rotation 有值" "$rr_rot"; fi
# --bake：宽高交换
"$NEW_CLI" media rotate-right "$WORK/src.mp4" "$WORK/rrb.mp4" --bake >/dev/null 2>&1
rrb_dims=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$WORK/rrb.mp4")
assert_equal "rotate-right 烤入宽高交换" "720,1280" "$rrb_dims"
# rotate-180 / mirror：尺寸不变
"$NEW_CLI" media rotate-180 "$WORK/src.mp4" "$WORK/r180.mp4" --bake >/dev/null 2>&1
r180_dims=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$WORK/r180.mp4")
assert_equal "rotate-180 尺寸不变" "1280,720" "$r180_dims"
"$NEW_CLI" media mirror "$WORK/src.mp4" "$WORK/mir.mp4" >/dev/null 2>&1
mir_mode=$("$NEW_CLI" media mirror "$WORK/src.mp4" "$WORK/mir2.mp4" 2>/dev/null | grep -o '"mode":"[a-z-]*"')
assert_equal "mirror 恒烤入" '"mode":"transform-bake"' "$mir_mode"
# 两路径一致性（PSNR ≥ 20dB = 同向）
ffmpeg -y -v error -i "$WORK/rr.mp4" -c:v libx264 -preset fast -an "$WORK/rr-ref.mp4" 2>/dev/null
psnr=$(ffmpeg -v info -i "$WORK/rrb.mp4" -i "$WORK/rr-ref.mp4" -lavfi psnr -f null - 2>&1 | grep -o "average:[0-9.]*" | head -1 | cut -d: -f2 | cut -d. -f1)
if [ -n "$psnr" ] && [ "$psnr" -ge 20 ]; then report_pass; else report_fail "矩阵≡烤入 PSNR" "≥20" "$psnr"; fi
# 退化：音频容器 / 无视频流 / 缺参
"$NEW_CLI" media mirror "$WORK/src.mp4" "$WORK/y.mp3" >/dev/null 2>&1; assert_equal "变换→音频容器 exit" 1 "$?"
"$NEW_CLI" media rotate-left "$WORK/audio-src.m4a" "$WORK/y.mp4" >/dev/null 2>&1; assert_equal "纯音频变换 exit" 1 "$?"
"$NEW_CLI" media mirror "$WORK/src.mp4" >/dev/null 2>&1; assert_equal "变换缺参数 exit" 1 "$?"

# ── 烤入语义补全：净角度 / convert --bake / info 恒显旋转 ──
# rotate-right --bake 于 -90° 源 = 净 0°（转正，尺寸不变）
"$NEW_CLI" media rotate-right "$WORK/rot90.mp4" "$WORK/net0.mp4" --bake >/dev/null 2>&1
net0_dims=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$WORK/net0.mp4")
assert_equal "净角度 0° 转正尺寸不变" "1280,720" "$net0_dims"
# bake 命令：带矩阵源物理化（原 convert --bake 已退休）
"$NEW_CLI" media bake "$WORK/rot90.mp4" "$WORK/cb.mp4" >/dev/null 2>&1
cb_dims=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$WORK/cb.mp4")
assert_equal "bake 烤实宽高对调" "720,1280" "$cb_dims"
cb_sd=$(ffprobe -v error -select_streams v:0 -show_entries side_data=rotation -of default=noprint_wrappers=1 "$WORK/cb.mp4" 2>/dev/null | wc -l | tr -d ' ')
assert_equal "烤实后矩阵消失" "0" "$cb_sd"
# info 恒显 rotation + 显示尺寸
info_out=$("$NEW_CLI" media info "$WORK/src.mp4" 2>/dev/null)
if echo "$info_out" | grep -q '"rotation":0'; then report_pass; else report_fail "info 无旋转源恒显 0" "rotation:0" "$info_out"; fi
info_rot=$("$NEW_CLI" media info "$WORK/rot90.mp4" 2>/dev/null)
if echo "$info_rot" | grep -q '"display_width":720' && echo "$info_rot" | grep -q '"display_height":1280'; then report_pass; else report_fail "info 显示尺寸对调" "720x1280" "$info_rot"; fi

# ── 竖拍 × preset 降档回归（旋转审计补丁：applyPresetToParams 曾漏设 rotation）──
ffmpeg -y -v error -display_rotation 90 -i "$WORK/src4k.mp4" -c copy "$WORK/rot4k.mp4"
"$NEW_CLI" media convert "$WORK/rot4k.mp4" "$WORK/rotyt.mp4" --preset youtube >/dev/null 2>&1
rotyt_dims=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$WORK/rotyt.mp4")
assert_equal "竖拍4K+preset 烤实竖屏" "608,1080" "$rotyt_dims"
rotyt_sd=$(ffprobe -v error -select_streams v:0 -show_entries side_data=rotation -of default=noprint_wrappers=1 "$WORK/rotyt.mp4" 2>/dev/null | wc -l | tr -d ' ')
assert_equal "竖拍preset 矩阵已烤实" "0" "$rotyt_sd"

# ── 可烤元数据 #2 SAR：老 DVD 变形宽银幕（720x576 SAR 16:15 → 显示 768x576）──
ffmpeg -y -v error -f lavfi -i "testsrc2=size=720x576:rate=25:duration=3" -vf setsar=16/15 -c:v libx264 -preset ultrafast -an "$WORK/ana.mp4"
ana_info=$("$NEW_CLI" media info "$WORK/ana.mp4" 2>/dev/null)
if echo "$ana_info" | grep -q '"sar_num":16' && echo "$ana_info" | grep -q '"display_width":768'; then report_pass; else report_fail "SAR 探测与显示尺寸" "16:15→768" "$ana_info"; fi
if echo "$ana_info" | grep -q '"kind":"aspect-ratio"'; then report_pass; else report_fail "SAR 建议" "aspect-ratio" "$ana_info"; fi
"$NEW_CLI" media convert "$WORK/ana.mp4" "$WORK/ana-out.mp4" --screen 360p >/dev/null 2>&1
ana_dims=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height,sample_aspect_ratio -of default=noprint_wrappers=1:nokey=1 "$WORK/ana-out.mp4" 2>/dev/null | tr "\n" " " | sed "s/ *$//")
assert_equal "SAR 缩放归一(480x360 1:1)" "480 360 1:1" "$ana_dims"

# ── bake 一级命令：显示元数据物理化 ──
# 双烤夹具（旋转 -90 + SAR 16:15 → 显示 576x768）
ffmpeg -y -v error -f lavfi -i "testsrc2=size=720x576:rate=25:duration=3" -vf "setsar=16/15" -c:v libx264 -preset ultrafast -an "$WORK/dual.mp4"
ffmpeg -y -v error -display_rotation 90 -i "$WORK/dual.mp4" -c copy "$WORK/dual90.mp4"
info_out=$("$NEW_CLI" media info "$WORK/dual90.mp4" 2>/dev/null)
if echo "$info_out" | grep -q '"bakeable":\["rotation","sar"\]'; then report_pass; else report_fail "info bakeable 双项" '["rotation","sar"]' "$info_out"; fi
if echo "$info_out" | grep -q '"kind":"bakeable"'; then report_pass; else report_fail "info bake 建议" "bakeable kind" "$info_out"; fi
out=$("$NEW_CLI" media bake "$WORK/dual90.mp4" "$WORK/baked.mp4" 2>/dev/null); exit_code=$?
assert_equal "bake 双烤 exit" 0 "$exit_code"
if echo "$out" | grep -q '"baked":\["rotation","sar"\]'; then report_pass; else report_fail "baked 字段" '["rotation","sar"]' "$out"; fi
baked_dims=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height,sample_aspect_ratio -of default=noprint_wrappers=1:nokey=1 "$WORK/baked.mp4" 2>/dev/null | tr '\n' ' ' | sed 's/ *$//')
assert_equal "双烤 576x768 1:1" "576 768 1:1" "$baked_dims"
baked_rot=$(ffprobe -v error -select_streams v:0 -show_entries side_data=rotation "$WORK/baked.mp4" 2>/dev/null | grep -c "rotation=")
assert_equal "烤后无矩阵" "0" "$baked_rot"
ffmpeg -v error -i "$WORK/baked.mp4" -f null - 2>&1 && report_pass || report_fail "烤后全解码" "无损" "失败"
# 无可烤幂等：baked=[] 而非缺省
out=$("$NEW_CLI" media bake "$WORK/src.mp4" "$WORK/idem.mp4" 2>/dev/null)
if echo "$out" | grep -q '"baked":\[\]'; then report_pass; else report_fail "无可烤 baked=[]" "空数组" "$out"; fi
# bake 退化
"$NEW_CLI" media bake "$WORK/audio-src.m4a" "$WORK/y.mp4" >/dev/null 2>&1; assert_equal "纯音频 bake exit" 1 "$?"
"$NEW_CLI" media bake "$WORK/src.mp4" >/dev/null 2>&1; assert_equal "bake 缺参数 exit" 1 "$?"

# ── 截图 ──
out=$("$NEW_CLI" media screenshot "$WORK/src.mp4" 2>/dev/null); ec=$?
assert_equal "screenshot 缺省中间帧 exit" 0 "$ec"
if echo "$out" | grep -q '"timestamp_seconds":'; then report_pass; else report_fail "screenshot 字段" "timestamp" "$out"; fi
# 单帧 --time 3
"$NEW_CLI" media screenshot "$WORK/src.mp4" --time 3 --output "$WORK/shot3.jpg" >/dev/null 2>&1
assert_equal "screenshot --time exit" 0 "$?"
if [ -s "$WORK/shot3.jpg" ]; then report_pass; else report_fail "screenshot --time 产出" "非空" "空"; fi
# 多帧 --count 4
rm -rf "$WORK/shots"
"$NEW_CLI" media screenshot "$WORK/src.mp4" --count 4 --output-dir "$WORK/shots" >/dev/null 2>&1
shot_count=$(ls "$WORK/shots"/*.jpg 2>/dev/null | wc -l | tr -d ' ')
assert_equal "screenshot --count 4 产出 4 帧" "4" "$shot_count"
# --every 1.5s
rm -rf "$WORK/shots-every"
"$NEW_CLI" media screenshot "$WORK/src.mp4" --every 1.5s --output-dir "$WORK/shots-every" >/dev/null 2>&1
every_count=$(ls "$WORK/shots-every"/*.jpg 2>/dev/null | wc -l | tr -d ' ')
if [ "$every_count" -ge 2 ]; then report_pass; else report_fail "screenshot --every 产出" "≥2" "$every_count"; fi
# PNG 格式
"$NEW_CLI" media screenshot "$WORK/src.mp4" --time 1 --output "$WORK/shot.png" --format png >/dev/null 2>&1
assert_equal "screenshot PNG exit" 0 "$?"
if [ -s "$WORK/shot.png" ]; then report_pass; else report_fail "screenshot PNG 产出" "非空" "空"; fi
# 退化
"$NEW_CLI" media screenshot /nonexistent.mp4 >/dev/null 2>&1; assert_equal "screenshot 不存在 exit" 1 "$?"
"$NEW_CLI" media screenshot "$WORK/src.mp4" --time 999 --output "$WORK/x.jpg" >/dev/null 2>&1; assert_equal "screenshot 超时长 exit" 1 "$?"

# ── 剪辑类子命令：cover / insert-frame / clip / merge / speed（产物用 ffprobe 核）──
# 2026-12-10 Rust 换栈起入验收。Go 版这几个命令的产物各有毛病（clip 只剩音轨、speed 丢音轨、
# merge 带音轨直接失败、insert-frame 掉帧），拿 Go 二进制跑时这一节不过，属预期
ffmpeg -y -v error -f lavfi -i "testsrc2=size=300x200:duration=1" -frames:v 1 "$WORK/cover.jpg"
count_video_frames() { ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 "$1" 2>/dev/null | head -1; }
has_audio() { ffprobe -v error -select_streams a -show_entries stream=index -of csv=p=0 "$1" 2>/dev/null | grep -c .; }
src_frames=$(count_video_frames "$WORK/src.mp4")
# cover：画面与音频原样保留 + 内嵌封面（attached_pic）
out=$("$NEW_CLI" media cover "$WORK/src.mp4" "$WORK/cover.jpg" --output "$WORK/covered.mp4" 2>/dev/null); assert_equal "cover exit" 0 "$?"
if echo "$out" | grep -q '"cover_image"'; then report_pass; else report_fail "cover 字段" "cover_image" "$out"; fi
covered_pic=$(ffprobe -v error -select_streams v -show_entries stream_disposition=attached_pic -of csv=p=0 "$WORK/covered.mp4" 2>/dev/null | grep -c "^1$")
assert_equal "cover 内嵌封面流" "1" "$covered_pic"
covered_streams=$(ffprobe -v error -show_entries stream=codec_type,codec_name -of csv=p=0 "$WORK/covered.mp4" 2>/dev/null | tr '\n' ' ' | sed 's/ *$//')
assert_equal "cover 画面与音轨保留" "h264,video aac,audio mjpeg,video" "$covered_streams"
"$NEW_CLI" media cover "$WORK/src.mp4" >/dev/null 2>&1; assert_equal "cover 缺封面图 exit" 1 "$?"
"$NEW_CLI" media cover "$WORK/src.mp4" /nonexistent.jpg --output "$WORK/x.mp4" >/dev/null 2>&1; assert_equal "cover 封面不存在 exit" 1 "$?"
# insert-frame：开头 / 末尾各多一帧，音轨仍在
"$NEW_CLI" media insert-frame "$WORK/src.mp4" "$WORK/cover.jpg" --output "$WORK/framed.mp4" >/dev/null 2>&1; assert_equal "insert-frame exit" 0 "$?"
assert_equal "insert-frame 帧数 +1" "$((src_frames + 1))" "$(count_video_frames "$WORK/framed.mp4")"
assert_equal "insert-frame 音轨仍在" "1" "$(has_audio "$WORK/framed.mp4")"
out=$("$NEW_CLI" media insert-frame "$WORK/src.mp4" "$WORK/cover.jpg" --back --output "$WORK/framed-back.mp4" 2>/dev/null)
if echo "$out" | grep -q '"position":"back"'; then report_pass; else report_fail "insert-frame --back 字段" "position:back" "$out"; fi
assert_equal "insert-frame --back 帧数 +1" "$((src_frames + 1))" "$(count_video_frames "$WORK/framed-back.mp4")"
# clip：帧精确——[50, 100) 出 50 帧；秒区间 [1s, 3s) 出 60 帧；画面与音轨都在
"$NEW_CLI" media clip "$WORK/src.mp4" --frame-from 50 --frame-to 100 --output "$WORK/clip-f.mp4" >/dev/null 2>&1; assert_equal "clip 帧区间 exit" 0 "$?"
assert_equal "clip [50,100) 出 50 帧" "50" "$(count_video_frames "$WORK/clip-f.mp4")"
assert_equal "clip 帧区间 音轨在" "1" "$(has_audio "$WORK/clip-f.mp4")"
"$NEW_CLI" media clip "$WORK/src.mp4" --seconds-from 1 --seconds-to 3 --output "$WORK/clip-s.mp4" >/dev/null 2>&1; assert_equal "clip 秒区间 exit" 0 "$?"
assert_equal "clip [1s,3s) 出 60 帧" "60" "$(count_video_frames "$WORK/clip-s.mp4")"
"$NEW_CLI" media clip --frame-from 5 >/dev/null 2>&1; assert_equal "clip 帧模式缺视频 exit" 1 "$?"
"$NEW_CLI" media clip "$WORK/src.mp4" --from 3 --to 3 >/dev/null 2>&1; assert_equal "clip 空区间 exit" 1 "$?"
# merge：两段首尾相接（帧数相加）；没音轨的段补静音，音轨不整段丢
ffmpeg -y -v error -f lavfi -i "testsrc2=size=640x360:rate=30:duration=2" -c:v libx264 -preset ultrafast -an "$WORK/silent.mp4"
"$NEW_CLI" media merge "$WORK/silent.mp4" "$WORK/silent.mp4" "$WORK/merged.mp4" >/dev/null 2>&1; assert_equal "merge exit" 0 "$?"
assert_equal "merge 帧数相加" "$((2 * $(count_video_frames "$WORK/silent.mp4")))" "$(count_video_frames "$WORK/merged.mp4")"
"$NEW_CLI" media merge "$WORK/silent.mp4" "$WORK/src.mp4" "$WORK/merged-av.mp4" >/dev/null 2>&1; assert_equal "merge 带音轨段 exit" 0 "$?"
assert_equal "merge 音轨在（无声段补静音）" "1" "$(has_audio "$WORK/merged-av.mp4")"
"$NEW_CLI" media merge "$WORK/silent.mp4" "$WORK/src.mp4" "$WORK/x.mp4" --reference /nonexistent.mp4 >/dev/null 2>&1; assert_equal "merge 基准不在列表 exit" 1 "$?"
# speed：2 倍速时长减半，音轨仍在
out=$("$NEW_CLI" media speed "$WORK/src.mp4" --factor 2 --output "$WORK/fast.mp4" 2>/dev/null); assert_equal "speed exit" 0 "$?"
if echo "$out" | grep -q '"output_duration_seconds":3'; then report_pass; else report_fail "speed 时长减半" "3" "$out"; fi
assert_equal "speed 音轨仍在" "1" "$(has_audio "$WORK/fast.mp4")"
"$NEW_CLI" media speed "$WORK/src.mp4" --factor 11 >/dev/null 2>&1; assert_equal "speed 倍率越界 exit" 1 "$?"
"$NEW_CLI" media speed "$WORK/src.mp4" >/dev/null 2>&1; assert_equal "speed 缺倍率 exit" 1 "$?"

# ── 取消：只给 CLI 进程发 SIGTERM（GUI 的「停止」就是这样发的）──
# 2026-12-10 Rust 换栈起入验收：引擎要结束正在跑的子进程、清掉半成品、如实报取消。
# Go 的媒体引擎不看取消标记（信号发出后照样跑完、报成功），拿 Go 二进制跑这一节不过，属预期。
# 夹具是 320×240、3000 帧的测试片：不到 1MB，转成 av1 要编好几秒——够信号落在编码中途
ffmpeg -y -v error -f lavfi -i "testsrc=duration=120:size=320x240:rate=25" -pix_fmt yuv420p "$WORK/long.mp4"
"$NEW_CLI" media convert "$WORK/long.mp4" "$WORK/cancel-out.mp4" --codec av1 >"$WORK/cancel.out" 2>/dev/null &
cancel_pid=$!
# 等它真的开始编：输出旁边出现临时文件（至多 10 秒）
cancel_waited=0
while [ -z "$(ls "$WORK"/.zpack-* 2>/dev/null | head -1)" ] && [ "$cancel_waited" -lt 200 ]; do sleep 0.05; cancel_waited=$((cancel_waited + 1)); done
kill -TERM "$cancel_pid" 2>/dev/null
# 该在几秒内退出（取消在下一行进度到来时生效），不等编码跑完
cancel_ticks=0
while kill -0 "$cancel_pid" 2>/dev/null && [ "$cancel_ticks" -lt 150 ]; do sleep 0.05; cancel_ticks=$((cancel_ticks + 1)); done
if kill -0 "$cancel_pid" 2>/dev/null; then
  kill -9 "$cancel_pid" 2>/dev/null; pkill -9 -f "$WORK/cancel-out" 2>/dev/null; wait "$cancel_pid" 2>/dev/null
  report_fail "取消后及时退出" "SIGTERM 后 7.5 秒内退出" "还在编（取消没生效）"
else
  wait "$cancel_pid"; assert_equal "取消 exit" 1 "$?"
fi
assert_equal "取消如实报告" '{"is_success":false,"error_info":"操作已被用户取消"}' "$(head -1 "$WORK/cancel.out")"
assert_equal "取消后无半成品" "0" "$(ls "$WORK"/.zpack-* 2>/dev/null | wc -l | tr -d ' ')"

# ── HDR 家族与 HEIC 家族的图片解码（2026-12-10 起由 Rust 引擎起内置 FFmpeg 的子进程取像素：
# 浮点族读解码器原样吐出的像素、自己解释与滚降——swscale 在像素格式之间转换会把超过 1 的值钳到 1）──
# EXR SDR 夹具：ffmpeg 直转（sRGB 值域浮点——直通路径）
ffmpeg -y -v error -f lavfi -i "testsrc2=size=160x120:duration=1" -frames:v 1 -vf "format=gbrpf32le" "$WORK/hdr-sdr.exr" 2>/dev/null
out=$("$NEW_CLI" image info "$WORK/hdr-sdr.exr" 2>/dev/null); ec=$?
assert_equal "EXR info exit" 0 "$ec"
if echo "$out" | grep -q '"format":"exr"'; then report_pass; else report_fail "EXR info 格式字段" "exr" "$out"; fi
if echo "$out" | grep -q '"width":160'; then report_pass; else report_fail "EXR info 尺寸" "160" "$out"; fi
# EXR 解码：与 ffmpeg rgb24 参照逐像素（±2 浮点舍入）
"$NEW_CLI" image convert "$WORK/hdr-sdr.exr" "$WORK/hdr-sdr.png" >/dev/null 2>&1
python3 -I - "$WORK/hdr-sdr.exr" "$WORK/hdr-sdr.png" <<'PYX'
import subprocess, sys
def raw(p, fmt):
    return subprocess.run(['ffmpeg','-v','error','-i',p,'-pix_fmt',fmt,'-f','rawvideo','-'], capture_output=True).stdout
ref = raw(sys.argv[1], 'rgb24'); mine = raw(sys.argv[2], 'rgb24')
sys.exit(0 if len(ref)==len(mine) and max(abs(a-b) for a,b in zip(mine,ref))<=2 else 1)
PYX
assert_equal "EXR 解码 vs ffmpeg（±2）" 0 "$?"
# EXR 真 HDR 夹具：python 直造无压缩 FLOAT（R=4.0 G=2.0 B=1.0）
python3 -I - "$WORK" <<'PYX'
import struct, sys
def attr(n,t,d): return n.encode()+b'\0'+t.encode()+b'\0'+struct.pack('<I',len(d))+d
def cle(n): return n.encode()+b'\0'+struct.pack('<i',2)+b'\x00'+b'\0\0\0'+struct.pack('<ii',1,1)
W,H=4,2
hdr=b'\x76\x2f\x31\x01'+struct.pack('<I',2)
hdr+=attr('channels','chlist',cle('B')+cle('G')+cle('R')+b'\0')
hdr+=attr('compression','compression',struct.pack('<B',0))
hdr+=attr('dataWindow','box2i',struct.pack('<4i',0,0,W-1,H-1))
hdr+=attr('displayWindow','box2i',struct.pack('<4i',0,0,W-1,H-1))
hdr+=attr('lineOrder','lineOrder',struct.pack('<B',0))
hdr+=attr('pixelAspectRatio','float',struct.pack('<f',1.0))
hdr+=attr('screenWindowCenter','v2f',struct.pack('<2f',0,0))
hdr+=attr('screenWindowWidth','float',struct.pack('<f',1.0))
hdr+=b'\0'
chunks=[struct.pack('<II',y,W*3*4)+b''.join(struct.pack('<f',v)*W for v in (1.0,2.0,4.0)) for y in range(H)]
off=b''; body=b''
for c in chunks:
    off+=struct.pack('<Q',len(hdr)+8*H+len(body)); body+=c
open(sys.argv[1]+'/hdr-true.exr','wb').write(hdr+off+body)
PYX
"$NEW_CLI" image convert "$WORK/hdr-true.exr" "$WORK/hdr-true.png" >/dev/null 2>&1
python3 -I - "$WORK/hdr-true.png" <<'PYX'
import subprocess, sys
px = subprocess.run(['ffmpeg','-v','error','-i',sys.argv[1],'-f','rawvideo','-pix_fmt','rgb24','-'], capture_output=True).stdout
r,g,b = px[0],px[1],px[2]
# W=4 Reinhard: R=4→1.0 G=2→0.75 B=1→0.53125
sys.exit(0 if abs(r-255)<=1 and abs(g-191)<=1 and abs(b-135)<=1 else 1)
PYX
assert_equal "EXR 真 HDR tonemap（Reinhard 手算值）" 0 "$?"
# AVIF：与系统 ffmpeg 直出的 rgba 逐位相同。整数族（HEIC 家族）把 YUV → RGB 交给 swscale；
# Go 绕过一道 rgba64le 再取高字节，那条路没有加速实现、与标准转换差到 76 级，Rust 不绕
ffmpeg -y -v error -f lavfi -i "testsrc2=size=80x60:duration=1" -frames:v 1 -c:v libsvtav1 "$WORK/avif.avif" 2>/dev/null
"$NEW_CLI" image convert "$WORK/avif.avif" "$WORK/avif-out.png" >/dev/null 2>&1; assert_equal "AVIF convert exit" 0 "$?"
python3 -I - "$WORK/avif.avif" "$WORK/avif-out.png" <<'PYX'
import subprocess, sys
def rgba(p):
    return subprocess.run(['ffmpeg','-v','error','-nostdin','-noautorotate','-i',p,'-frames:v','1','-pix_fmt','rgba','-f','rawvideo','-'], capture_output=True).stdout
ref, mine = rgba(sys.argv[1]), rgba(sys.argv[2])
sys.exit(0 if ref and ref == mine else 1)
PYX
assert_equal "AVIF 解码 vs ffmpeg rgba（逐位）" 0 "$?"

# ── HEIC：macOS 的 sips 造（别的系统没有 sips，这一节跳过）──
if command -v sips >/dev/null 2>&1; then
  # 多块拼成的大图：ffprobe 把流尺寸报成第一块瓦片的，以主条目的 ispe 为准
  ffmpeg -y -v error -f lavfi -i "testsrc2=size=1300x1700:duration=1" -frames:v 1 "$WORK/heic-big.png" 2>/dev/null
  sips -s format heic "$WORK/heic-big.png" --out "$WORK/heic-big.heic" >/dev/null 2>&1
  out=$("$NEW_CLI" image info "$WORK/heic-big.heic" 2>/dev/null); ec=$?
  assert_equal "HEIC info exit" 0 "$ec"
  if echo "$out" | grep -q '"format":"heic","width":1300,"height":1700'; then report_pass; else report_fail "HEIC info 尺寸（主条目的 ispe，不是瓦片）" "1300×1700" "$out"; fi
  "$NEW_CLI" image convert "$WORK/heic-big.heic" "$WORK/heic-big-out.png" >/dev/null 2>&1; assert_equal "HEIC convert exit" 0 "$?"
  python3 -I - "$WORK/heic-big.heic" "$WORK/heic-big-out.png" <<'PYX'
import subprocess, sys
def rgba(p):
    return subprocess.run(['ffmpeg','-v','error','-nostdin','-noautorotate','-i',p,'-frames:v','1','-pix_fmt','rgba','-f','rawvideo','-'], capture_output=True).stdout
ref, mine = rgba(sys.argv[1]), rgba(sys.argv[2])
sys.exit(0 if ref and ref == mine else 1)
PYX
  assert_equal "HEIC 解码 vs ffmpeg rgba（逐位）" 0 "$?"

  # 四色块的 24×16 小图（左上红、右上绿、左下蓝、右下白）：sips 写的 irot 角度是 0，就地改成 1 / 2 / 3
  # （逆时针 90° 的个数；盒子大小不变）——方向记在容器里，转出来四个角的颜色跟着换
  ffmpeg -y -v error -f lavfi -i "color=c=0xDC1E1E:s=12x8:d=1" -f lavfi -i "color=c=0x1EC81E:s=12x8:d=1" -f lavfi -i "color=c=0x1E1EDC:s=12x8:d=1" -f lavfi -i "color=c=0xF0F0F0:s=12x8:d=1" -filter_complex "[0:v][1:v]hstack[top];[2:v][3:v]hstack[bottom];[top][bottom]vstack" -frames:v 1 "$WORK/blocks.png" 2>/dev/null
  sips -s format heic "$WORK/blocks.png" --out "$WORK/blocks.heic" >/dev/null 2>&1
  python3 -I - "$WORK" <<'PYX'
import sys
work = sys.argv[1]
data = open(work + '/blocks.heic', 'rb').read()
at = data.index(b'irot')
if data[at + 4] != 0:
    sys.exit(1)
for angle in (1, 2, 3):
    changed = bytearray(data)
    changed[at + 4] = angle
    open('%s/rot-%d.heic' % (work, angle), 'wb').write(changed)
PYX
  assert_equal "HEIC 造 irot 夹具（sips 写的 irot 角度是 0）" 0 "$?"
  # 四个角的颜色：按最大的通道认（三通道都亮的是白）
  corner_check() {  # corner_check <png> <期望：四个字，左上右上左下右下>
    python3 -I - "$1" "$2" <<'PYX'
import subprocess, sys
raw = subprocess.run(['ffmpeg','-v','error','-i',sys.argv[1],'-frames:v','1','-f','rawvideo','-pix_fmt','rgb24','-'], capture_output=True).stdout
size = subprocess.run(['ffprobe','-v','error','-select_streams','v:0','-show_entries','stream=width,height','-of','csv=p=0',sys.argv[1]], capture_output=True).stdout.decode().strip().split(',')
width, height = int(size[0]), int(size[1])
def name(x, y):
    r, g, b = raw[(y * width + x) * 3:(y * width + x) * 3 + 3]
    if min(r, g, b) > 180: return '白'
    return '红' if r >= g and r >= b else ('绿' if g >= b else '蓝')
got = name(1, 1) + name(width - 2, 1) + name(1, height - 2) + name(width - 2, height - 2)
sys.exit(0 if got == sys.argv[2] else 1)
PYX
  }
  for spec in "1:8:16x24:绿白红蓝" "2:3:24x16:白蓝绿红" "3:6:16x24:蓝红白绿"; do
    IFS=: read -r angle orientation dims corners <<<"$spec"
    out=$("$NEW_CLI" image info "$WORK/rot-$angle.heic" 2>/dev/null)
    if echo "$out" | grep -q "\"orientation\":$orientation,\"display_width\":${dims%x*},\"display_height\":${dims#*x}"; then report_pass; else report_fail "HEIC irot=$angle 的方向与观看态尺寸" "orientation ${orientation}，$dims" "$out"; fi
    "$NEW_CLI" image convert "$WORK/rot-$angle.heic" "$WORK/rot-$angle.png" >/dev/null 2>&1; ec=$?
    assert_equal "HEIC irot=$angle convert exit" 0 "$ec"
    assert_equal "HEIC irot=$angle 观看态尺寸" "$dims" "$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$WORK/rot-$angle.png" 2>/dev/null | tr ',' 'x')"
    corner_check "$WORK/rot-$angle.png" "$corners"; assert_equal "HEIC irot=$angle 四个角的颜色" 0 "$?"
  done
fi

# ── zpack ffmpeg 透传 + JXL 解码链（捆绑 CLI 自产夹具=自举验证）──
out=$("$NEW_CLI" ffmpeg -version 2>/dev/null); ec=$?
assert_equal "ffmpeg 透传 -version exit" 0 "$ec"
if echo "$out" | grep -q "ffmpeg version"; then report_pass; else report_fail "ffmpeg -version 输出" "ffmpeg version 头" "$out"; fi
if echo "$out" | grep -q "libjxl"; then report_pass; else report_fail "静态构建含 libjxl" "libjxl 配置行" "$out"; fi
# 透传真实转码
"$NEW_CLI" ffmpeg -y -v error -f lavfi -i "sine=frequency=440:duration=2" "$WORK/ff-sine.mp3" >/dev/null 2>&1
if [ -s "$WORK/ff-sine.mp3" ]; then report_pass; else report_fail "ffmpeg 透传转码产出" "非空" "空"; fi
# 退出码原样传播（ffmpeg 非法参数=1）
"$NEW_CLI" ffmpeg -definitely-invalid-flag >/dev/null 2>&1; ec=$?
if [ "$ec" -ne 0 ]; then report_pass; else report_fail "ffmpeg 退出码传播" "非0" "$ec"; fi
# 进程内直调：零落盘（无缓存目录/无临时文件产生）
"$NEW_CLI" ffmpeg -version >/dev/null 2>&1; assert_equal "ffmpeg 进程内直调 exit" 0 "$?"
if [ ! -d "$HOME/Library/Caches/zpack" ] && [ ! -d "$HOME/.cache/zpack" ]; then report_pass; else report_fail "ffmpeg 零释放" "无缓存目录" "存在"; fi
# 管道输出不丢（cgo exit 不 flush 的坑已修——setvbuf 行缓冲）
if "$NEW_CLI" ffmpeg -version 2>/dev/null | grep -q "ffmpeg version"; then report_pass; else report_fail "ffmpeg 管道输出" "version 可见" "空"; fi
# JXL：捆绑 ffmpeg 编码夹具 → image 通道解码（整链路自举）
"$NEW_CLI" ffmpeg -y -v error -i "$WORK/src.mp4" -frames:v 1 -c:v libjxl "$WORK/jxl-test.jxl" >/dev/null 2>&1
if [ -s "$WORK/jxl-test.jxl" ]; then report_pass; else report_fail "JXL 夹具（捆绑 ffmpeg 编码）" "非空" "空"; fi
if [ -s "$WORK/jxl-test.jxl" ]; then
  "$NEW_CLI" image convert "$WORK/jxl-test.jxl" "$WORK/jxl-out.png" >/dev/null 2>&1
  jxl_dim=$(ffprobe -v error -show_entries stream=width,height -of csv=p=0 "$WORK/jxl-out.png" 2>/dev/null | head -1)
  src_dim=$(ffprobe -v error -show_entries stream=width,height -of csv=p=0 "$WORK/src.mp4" 2>/dev/null | head -1)
  assert_equal "JXL 解码尺寸=源" "$src_dim" "$jxl_dim"
fi

# ── 图片长尾与透明通道（夹具是入库的合成小图：rust-cli/tests/fixtures/image-libav，来历见同目录 make.sh）──
IMAGE_FX="$(cd "$(dirname "$0")/.." && pwd)/rust-cli/tests/fixtures/image-libav"
if [ -d "$IMAGE_FX" ]; then
  # 无损的 JPEG XL：从源图无损编码，转回 PNG 与源图转出的 PNG 逐字节相同
  "$NEW_CLI" ffmpeg -y -v error -i "$IMAGE_FX/rgb96.png" -frames:v 1 -c:v libjxl -distance 0 "$WORK/jxl-lossless.jxl" >/dev/null 2>&1
  "$NEW_CLI" image convert "$WORK/jxl-lossless.jxl" "$WORK/jxl-lossless-out.png" >/dev/null 2>&1; ec=$?
  assert_equal "无损 JXL convert exit" 0 "$ec"
  "$NEW_CLI" image convert "$IMAGE_FX/rgb96.png" "$WORK/jxl-source.png" >/dev/null 2>&1
  if cmp -s "$WORK/jxl-lossless-out.png" "$WORK/jxl-source.png"; then report_pass; else report_fail "无损 JXL 解出来与源图逐字节相同" "相同" "不同"; fi

  # 库读不了、明确认得出才交给 FFmpeg 的长尾，以及容器里的透明通道：无损的那几张转成 PNG 与各自的源图逐字节相同
  for pair in "bilevel.png fax-2d.tif" "bilevel.png fax-2d-lsb.tif" "bilevel.png lsb-lzw.tif" "bilevel.png lsb-packbits.tif" "rgb16.png lzma-xz.tif" "rgb16.png lossless.jpg" "rgb16.png lossless-12.jpg" "alpha-source.png alpha.avif"; do
    set -- $pair
    "$NEW_CLI" image convert "$IMAGE_FX/$2" "$WORK/tail-$2.png" >/dev/null 2>&1; ec=$?
    assert_equal "$2 convert exit" 0 "$ec"
    "$NEW_CLI" image convert "$IMAGE_FX/$1" "$WORK/tail-$1.png" >/dev/null 2>&1
    if cmp -s "$WORK/tail-$2.png" "$WORK/tail-$1.png"; then report_pass; else report_fail "$2 解出来与源图逐字节相同" "相同" "不同"; fi
  done
  # 透明通道是容器里的另一张辅助图，FFmpeg 不会自己并上去：底行必须是透明的
  python3 -I - "$WORK/tail-alpha.avif.png" <<'PYX'
import subprocess, sys
raw = subprocess.run(['ffmpeg','-v','error','-i',sys.argv[1],'-frames:v','1','-f','rawvideo','-pix_fmt','rgba','-'], capture_output=True).stdout
sys.exit(0 if raw[:3] and raw[3] == 255 and raw[-1] == 0 else 1)
PYX
  assert_equal "AVIF 的透明通道（顶行不透明、底行透明）" 0 "$?"
  # HEIC 的透明通道同理（容器里的另一张辅助图）
  "$NEW_CLI" image convert "$IMAGE_FX/alpha.heic" "$WORK/tail-alpha.heic.png" >/dev/null 2>&1; ec=$?
  assert_equal "alpha.heic convert exit" 0 "$ec"
  python3 -I - "$WORK/tail-alpha.heic.png" <<'PYX'
import subprocess, sys
raw = subprocess.run(['ffmpeg','-v','error','-i',sys.argv[1],'-frames:v','1','-f','rawvideo','-pix_fmt','rgba','-'], capture_output=True).stdout
sys.exit(0 if raw[:3] and raw[3] > 247 and raw[-1] < 8 else 1)
PYX
  assert_equal "HEIC 的透明通道（顶行不透明、底行透明）" 0 "$?"
  # 多块拼的 HEIC：尺寸取主条目的 ispe，拼出整幅——ffprobe 报的是瓦片的 512×512
  out=$("$NEW_CLI" image info "$IMAGE_FX/grid.heic" 2>/dev/null); ec=$?
  assert_equal "多块拼的 HEIC info exit" 0 "$ec"
  if echo "$out" | grep -q '"format":"heic","width":1100,"height":300'; then report_pass; else report_fail "多块拼的 HEIC 报整幅的尺寸" "1100x300" "$out"; fi
  "$NEW_CLI" image convert "$IMAGE_FX/grid.heic" "$WORK/tail-grid.png" >/dev/null 2>&1; ec=$?
  assert_equal "多块拼的 HEIC convert exit" 0 "$ec"
  assert_equal "多块拼的 HEIC 解出来的尺寸" "1100x300" "$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$WORK/tail-grid.png" 2>/dev/null | tr ',' 'x')"
  # 有损的 JPEG 长尾（横向采样因子 3、12 位的 Huffman 编码）：解得出来、尺寸对
  for name in sample-3x1.jpg huffman-12.jpg; do
    "$NEW_CLI" image convert "$IMAGE_FX/$name" "$WORK/tail-$name.png" >/dev/null 2>&1; ec=$?
    assert_equal "$name convert exit" 0 "$ec"
    assert_equal "$name 尺寸" "64x48" "$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$WORK/tail-$name.png" 2>/dev/null | tr ',' 'x')"
  done
  # 坏了的、哪边都不支持的：报错、不留半成品
  for spec in "lossless-truncated.jpg:无法解码" "fax-2d-flipped.tif:传真数据损坏" "arith.jpg:暂不支持算术编码的 JPEG"; do
    name="${spec%%:*}"; needle="${spec#*:}"
    rm -f "$WORK/bad.png"
    out=$("$NEW_CLI" image convert "$IMAGE_FX/$name" "$WORK/bad.png" 2>/dev/null); ec=$?
    assert_equal "$name exit" 1 "$ec"
    if echo "$out" | grep -q "$needle"; then report_pass; else report_fail "$name 的报错原因" "$needle" "$out"; fi
    if [ ! -e "$WORK/bad.png" ]; then report_pass; else report_fail "$name 失败不留半成品" "无产物" "留下了 $WORK/bad.png"; fi
  done
fi

# ── office 转换（doc/wps → docx；内置 office_oxide 引擎；textutil 双向交叉验证）──
# HTML 必须声明 charset：不声明 textutil 按 Latin-1 读，中文进文档就是乱码
cat > "$WORK/office-src.html" <<'HTML'
<!DOCTYPE html><html><head><meta charset="utf-8"><title>zpack office gate</title></head>
<body><h1>zpack office gate</h1><p>Alpha Bravo 中文混排 123。</p></body></html>
HTML
textutil -convert doc -output "$WORK/legacy.doc" "$WORK/office-src.html" 2>/dev/null
[ -s "$WORK/legacy.doc" ] && report_pass || report_fail "textutil 造 doc 夹具" "非空" "空"
out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/modern.docx" 2>/dev/null); ec=$?
assert_equal "office convert exit" 0 "$ec"
if echo "$out" | grep -q '"source_format":"doc","target_format":"docx"'; then report_pass; else report_fail "office convert 字段" "doc→docx" "$out"; fi
# 内置引擎的结果没有 engine 字段
if echo "$out" | grep -q '"engine"'; then report_fail "内置引擎结果不带 engine" "无 engine 字段" "$out"; else report_pass; fi
# size_bytes 与落盘的产物对得上
if echo "$out" | grep -q "\"size_bytes\":$(stat -f%z "$WORK/modern.docx")}"; then report_pass; else report_fail "size_bytes 等于产物大小" "$(stat -f%z "$WORK/modern.docx")" "$out"; fi
# docx = zip 容器 + word/document.xml 存在
if unzip -l "$WORK/modern.docx" 2>/dev/null | grep -q "word/document.xml"; then report_pass; else report_fail "docx 结构" "word/document.xml" "缺失"; fi
# textutil 读回交叉验证（内容保真——中文也要对）
doc_text=$(textutil -convert txt -stdout "$WORK/modern.docx" 2>/dev/null)
if echo "$doc_text" | grep -q "Alpha Bravo"; then report_pass; else report_fail "转换内容保真（textutil 读回）" "含源文本" "内容缺失"; fi
if echo "$doc_text" | grep -q "中文混排"; then report_pass; else report_fail "中文保真（textutil 读回）" "含「中文混排」" "$doc_text"; fi
# 完好的文档不该有「读得不完整」的日志
office_err=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/again.docx" 2>&1 >/dev/null)
if echo "$office_err" | grep -q "读得不完整"; then report_fail "完好的文档不报读得不完整" "无此日志" "$office_err"; else report_pass; fi
# .wps（现代 WPS = doc 同构；同字节改名 → 魔数识别路径）
cp "$WORK/legacy.doc" "$WORK/renamed.wps"
out=$("$NEW_CLI" office convert "$WORK/renamed.wps" "$WORK/wps-out.docx" 2>/dev/null); ec=$?
assert_equal "wps 转换 exit" 0 "$ec"
if echo "$out" | grep -q '"source_format":"doc(wps)"'; then report_pass; else report_fail "wps 魔数识别" "doc(wps)" "$out"; fi
if textutil -convert txt -stdout "$WORK/wps-out.docx" 2>/dev/null | grep -q "Alpha Bravo"; then report_pass; else report_fail "wps 转换内容保真" "含源文本" "缺失"; fi
# 退化：损坏、非法目标、非法输入、非 OLE2 的 wps、输入不存在
printf 'garbage' > "$WORK/bad.doc"
"$NEW_CLI" office convert "$WORK/bad.doc" "$WORK/x.docx" >/dev/null 2>&1; assert_equal "损坏 doc exit" 1 "$?"
"$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/x.pdf" >/dev/null 2>&1; assert_equal "非法目标格式 exit" 1 "$?"
"$NEW_CLI" office convert "$WORK/office-src.html" "$WORK/x.docx" >/dev/null 2>&1; assert_equal "非法输入格式 exit" 1 "$?"
printf '\x00\x01\x02wps' > "$WORK/old.wps"
"$NEW_CLI" office convert "$WORK/old.wps" "$WORK/x.docx" >/dev/null 2>&1; assert_equal "非 OLE2 wps（WPS2000 引导） exit" 1 "$?"
"$NEW_CLI" office convert /nonexistent.doc "$WORK/x.docx" >/dev/null 2>&1; assert_equal "输入不存在 exit" 1 "$?"
"$NEW_CLI" office --help >/dev/null 2>&1; assert_equal "office --help exit" 0 "$?"
[ -e "$WORK/x.docx" ] && report_fail "失败不留半成品" "x.docx 不存在" "存在" || report_pass
# 失败不动输出路径上已有的文件
printf 'keep me' > "$WORK/kept.docx"
"$NEW_CLI" office convert "$WORK/bad.doc" "$WORK/kept.docx" >/dev/null 2>&1; assert_equal "坏文件转 exit" 1 "$?"
assert_equal "失败不动已有的输出文件" "keep me" "$(cat "$WORK/kept.docx")"
# 截掉的文档：要么转出读到的部分并在 stderr 上说哪里不完整，要么报无法读取——不许静默「成功」
head -c $(( $(stat -f%z "$WORK/legacy.doc") * 93 / 100 )) "$WORK/legacy.doc" > "$WORK/cut.doc"
cut_err=$("$NEW_CLI" office convert "$WORK/cut.doc" "$WORK/cut.docx" 2>&1 >/dev/null); cut_ec=$?
if { [ "$cut_ec" = 0 ] && echo "$cut_err" | grep -q "读得不完整"; } || { [ "$cut_ec" = 1 ] && echo "$cut_err" | grep -q "无法读取"; }; then report_pass
else report_fail "截断的文档如实报缺" "转成功要报读得不完整，或报无法读取" "exit=$cut_ec $cut_err"; fi
# 旗标：--libreoffice-path 缺值
"$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/x.docx" --libreoffice-path >/dev/null 2>&1; assert_equal "--libreoffice-path 缺值 exit" 1 "$?"

# ── office --try-* 外部引擎（条件式——按机器安装状态断言不同路径）──
if [ -d "/Applications/LibreOffice.app" ] || command -v soffice >/dev/null 2>&1; then
  # 源文件旁边原有的同名文件不该被 soffice 盖掉（Go 把输出目录设成目标所在目录，产物名固定是 <输入基名>.<扩展>）
  printf 'keep me too' > "$WORK/legacy.docx"
  out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/lo.docx" --try-libreoffice 2>/dev/null); ec=$?
  assert_equal "try-libreoffice 转换 exit" 0 "$ec"
  if echo "$out" | grep -q '"engine":"libreoffice"'; then report_pass; else report_fail "engine 字段" "libreoffice" "$out"; fi
  if textutil -convert txt -stdout "$WORK/lo.docx" 2>/dev/null | grep -q "Alpha Bravo"; then report_pass; else report_fail "LO 转换内容保真" "含源文本" "缺失"; fi
  assert_equal "LibreOffice 不盖源旁边的同名文件" "keep me too" "$(cat "$WORK/legacy.docx")"
  # 目录形态的指路（.app 包里自己找 soffice）
  LO_POINT="/Applications/LibreOffice.app"
  command -v soffice >/dev/null 2>&1 && LO_POINT="$(command -v soffice)"
  out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/lo-pointed.docx" --libreoffice-path "$LO_POINT" --try-libreoffice 2>/dev/null); ec=$?
  assert_equal "--libreoffice-path 指路 exit" 0 "$ec"
  if [ -s "$WORK/lo-pointed.docx" ]; then report_pass; else report_fail "--libreoffice-path 指路产物" "非空" "空"; fi
  # 指路指错了就报错，不悄悄回退到自动探测
  out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/lo-err.docx" --libreoffice-path /no/such/dir --try-libreoffice 2>/dev/null); ec=$?
  assert_equal "--libreoffice-path 指错 exit" 1 "$ec"
  if echo "$out" | grep -q "指定的 LibreOffice 路径下找不到 soffice"; then report_pass; else report_fail "指错的报错文案" "指定的 LibreOffice 路径下找不到 soffice" "$out"; fi
  # 优先级：LibreOffice 排在前面就用它；内置排在前面就不起 soffice（结果不带 engine 字段）
  out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/pr-lo-first.docx" --engine-priority libreoffice,builtin 2>/dev/null); ec=$?
  assert_equal "engine-priority LibreOffice 优先 exit" 0 "$ec"
  if echo "$out" | grep -q '"engine":"libreoffice"'; then report_pass; else report_fail "LibreOffice 优先时的 engine 字段" "libreoffice" "$out"; fi
  out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/pr-builtin-first.docx" --engine-priority builtin,libreoffice 2>/dev/null); ec=$?
  assert_equal "engine-priority 内置优先 exit" 0 "$ec"
  if echo "$out" | grep -q '"engine"'; then report_fail "内置优先时不带 engine" "无 engine 字段" "$out"; else report_pass; fi
  # 装了多份时点名其中一份（.app 包的路径）：就用它
  if [ -d /Applications/LibreOffice.app ]; then
    out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/pr-pointed-lo.docx" --engine-priority "libreoffice=/Applications/LibreOffice.app" 2>/dev/null); ec=$?
    assert_equal "engine-priority 点名 .app 包 exit" 0 "$ec"
    if echo "$out" | grep -q '"engine":"libreoffice"'; then report_pass; else report_fail "点名 .app 包时的 engine 字段" "libreoffice" "$out"; fi
  fi
  # 垃圾文件不交给外部套件（LibreOffice 会把它当纯文本「转」出一个报成功的文档）
  "$NEW_CLI" office convert "$WORK/bad.doc" "$WORK/lo-bad.docx" --try-libreoffice >/dev/null 2>&1; assert_equal "垃圾文件不交给 LibreOffice exit" 1 "$?"
  [ -e "$WORK/lo-bad.docx" ] && report_fail "垃圾文件无产物" "lo-bad.docx 不存在" "存在" || report_pass
else
  # 未装 LibreOffice：确定性报错（不是崩溃）
  out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/lo.docx" --try-libreoffice 2>/dev/null); ec=$?
  assert_equal "未装 LibreOffice 明确报错 exit" 1 "$ec"
  if echo "$out" | grep -q "未检测到 LibreOffice"; then report_pass; else report_fail "未装报错文案" "未检测到" "$out"; fi
fi
# 旗标互斥
"$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/x.docx" --try-wps --try-libreoffice >/dev/null 2>&1; assert_equal "try 旗标互斥 exit" 1 "$?"

# ── office --engine-priority：引擎优先级（排前面的先用，用不上换下一个）──
# 拿「指错的 LibreOffice 路径」当确定性用不上的引擎：指了路就不回退到自动探测，哪台机器上都是这个结果
out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/pr-fallback.docx" --engine-priority libreoffice,builtin --libreoffice-path /no/such/dir 2>"$WORK/pr-fallback.log"); ec=$?
assert_equal "engine-priority 回退到内置 exit" 0 "$ec"
if echo "$out" | grep -q '"source_format":"doc","target_format":"docx"'; then report_pass; else report_fail "engine-priority 回退后的字段" "doc→docx" "$out"; fi
if echo "$out" | grep -q '"engine"'; then report_fail "回退到内置不带 engine" "无 engine 字段" "$out"; else report_pass; fi
if textutil -convert txt -stdout "$WORK/pr-fallback.docx" 2>/dev/null | grep -q "Alpha Bravo"; then report_pass; else report_fail "engine-priority 回退产物内容" "含源文本" "缺失"; fi
if grep -q "跳过 LibreOffice（指定的 LibreOffice 路径下找不到 soffice" "$WORK/pr-fallback.log" && grep -q "），按优先级换下一个" "$WORK/pr-fallback.log"; then report_pass; else report_fail "回退时的过程日志" "跳过 LibreOffice…按优先级换下一个" "$(cat "$WORK/pr-fallback.log")"; fi
# 只点名一个用不上的：它自己的原因原样报、不留产物
out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/pr-one.docx" --engine-priority libreoffice --libreoffice-path /no/such/dir 2>/dev/null); ec=$?
assert_equal "engine-priority 只点名用不上的 exit" 1 "$ec"
if echo "$out" | grep -q "指定的 LibreOffice 路径下找不到 soffice"; then report_pass; else report_fail "只点名时的报错文案" "指定的 LibreOffice 路径下找不到 soffice" "$out"; fi
[ -e "$WORK/pr-one.docx" ] && report_fail "只点名失败不留半成品" "无产物" "有产物" || report_pass
# 全都转不成：挨个说原因（只有 OLE2 魔数的文件过得了门槛，内置引擎打不开）
printf '\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1' > "$WORK/hollow.doc"
out=$("$NEW_CLI" office convert "$WORK/hollow.doc" "$WORK/pr-all.docx" --engine-priority libreoffice,builtin --libreoffice-path /no/such/dir 2>/dev/null); ec=$?
assert_equal "engine-priority 全都转不成 exit" 1 "$ec"
if echo "$out" | grep -q "按优先级试过 2 个引擎都没转成：LibreOffice：指定的 LibreOffice 路径下找不到 soffice"; then report_pass; else report_fail "全都转不成的报错文案" "按优先级试过 2 个引擎都没转成…" "$out"; fi
if echo "$out" | grep -q "内置引擎：无法读取 .doc"; then report_pass; else report_fail "挨个说原因（内置引擎）" "内置引擎：无法读取 .doc" "$out"; fi
# 列表的校验：缺值、空列表、不认识的名字、与 --try-* 互斥
"$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/x.docx" --engine-priority >/dev/null 2>&1; assert_equal "engine-priority 缺值 exit" 1 "$?"
out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/x.docx" --engine-priority " , " 2>/dev/null); ec=$?
assert_equal "engine-priority 空列表 exit" 1 "$ec"
if echo "$out" | grep -q "至少要有一个引擎"; then report_pass; else report_fail "空列表的报错文案" "至少要有一个引擎" "$out"; fi
out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/x.docx" --engine-priority word 2>/dev/null); ec=$?
assert_equal "engine-priority 不认识的名字 exit" 1 "$ec"
if echo "$out" | grep -q "不认识的引擎：word"; then report_pass; else report_fail "不认识的名字的报错文案" "不认识的引擎：word" "$out"; fi
out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/x.docx" --engine-priority builtin --try-wps 2>/dev/null); ec=$?
assert_equal "engine-priority 与 try 互斥 exit" 1 "$ec"
if echo "$out" | grep -q "不能同时给"; then report_pass; else report_fail "互斥的报错文案" "不能同时给" "$out"; fi
# 大小写与空白都认、重复的只留一个
out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/pr-loose.docx" --engine-priority " BUILTIN , builtin " 2>/dev/null); ec=$?
assert_equal "engine-priority 宽松写法 exit" 0 "$ec"
[ -s "$WORK/pr-loose.docx" ] && report_pass || report_fail "宽松写法的产物" "非空" "空"
# 点名一份安装（引擎=路径）：只认那一份，不回退到探测——指错了就是这一项用不上，换下一个
out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/pr-pointed.docx" --engine-priority "libreoffice=/no/such/dir,builtin" 2>"$WORK/pr-pointed.log"); ec=$?
assert_equal "engine-priority 点名指错的 exit" 0 "$ec"
[ -s "$WORK/pr-pointed.docx" ] && report_pass || report_fail "点名指错后回退的产物" "非空" "空"
if grep -q "跳过 LibreOffice（指定的 LibreOffice 路径下找不到 soffice：/no/such/dir" "$WORK/pr-pointed.log"; then report_pass; else report_fail "点名指错时的过程日志" "跳过 LibreOffice（指定的…/no/such/dir…" "$(cat "$WORK/pr-pointed.log")"; fi
# office detect：四个引擎按固定顺序各一行；内置引擎恒有一份、带版本号。装了什么不断言（按机器不同）
out=$("$NEW_CLI" office detect 2>/dev/null); ec=$?
assert_equal "office detect exit" 0 "$ec"
for engine in builtin msoffice wps libreoffice; do
  if echo "$out" | grep -q "\"engine\":\"$engine\",\"label\":"; then report_pass; else report_fail "office detect 列出 $engine" "有这一行" "$out"; fi
done
if echo "$out" | grep -q '"label":"内置引擎","version":"[0-9]'; then report_pass; else report_fail "office detect 内置引擎带版本号" "version" "$out"; fi
"$NEW_CLI" office detect --help >/dev/null 2>&1; assert_equal "office detect --help exit" 0 "$?"

# ── office 全格式矩阵（xls→xlsx / ppt→pptx / WPS 别名 et/dps）──
printf 'name,score\nalpha,90\nbravo,85\n' > "$WORK/sheet.csv"
if command -v soffice >/dev/null 2>&1 || [ -x "/Applications/LibreOffice.app/Contents/MacOS/soffice" ]; then
  LO_BIN="/Applications/LibreOffice.app/Contents/MacOS/soffice"
  command -v soffice >/dev/null 2>&1 && LO_BIN="soffice"
  "$LO_BIN" --headless --convert-to xls --outdir "$WORK" "$WORK/sheet.csv" >/dev/null 2>&1
  cat > "$WORK/slides.fodp" <<'FODP'
<?xml version="1.0" encoding="UTF-8"?>
<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.2" office:mimetype="application/vnd.oasis.opendocument.presentation">
 <office:body><office:presentation>
  <draw:page draw:name="p1"><draw:frame><draw:text-box><text:p>SlideGate Alpha</text:p></draw:text-box></draw:frame></draw:page>
 </office:presentation></office:body>
</office:document>
FODP
  "$LO_BIN" --headless --convert-to ppt --outdir "$WORK" "$WORK/slides.fodp" >/dev/null 2>&1
  # xls → xlsx（内置 office_oxide）
  out=$("$NEW_CLI" office convert "$WORK/sheet.xls" "$WORK/sheet.xlsx" 2>/dev/null); ec=$?
  assert_equal "xls→xlsx exit" 0 "$ec"
  if echo "$out" | grep -q '"source_format":"xls","target_format":"xlsx"'; then report_pass; else report_fail "xls 字段" "xls→xlsx" "$out"; fi
  "$LO_BIN" --headless --convert-to csv --outdir "$WORK/rt" "$WORK/sheet.xlsx" >/dev/null 2>&1
  if grep -q "alpha" "$WORK/rt/sheet.csv" 2>/dev/null; then report_pass; else report_fail "xlsx 内容（LO csv 回读）" "alpha" "缺失"; fi
  # ppt → pptx（内置）
  out=$("$NEW_CLI" office convert "$WORK/slides.ppt" "$WORK/slides.pptx" 2>/dev/null); ec=$?
  assert_equal "ppt→pptx exit" 0 "$ec"
  if unzip -p "$WORK/slides.pptx" ppt/slides/slide1.xml 2>/dev/null | grep -q "SlideGate Alpha"; then report_pass; else report_fail "pptx 内容" "SlideGate" "缺失"; fi
  # LO 引擎的 xls 转换（产物名动态扩展）
  out=$("$NEW_CLI" office convert "$WORK/sheet.xls" "$WORK/sheet-lo.xlsx" --try-libreoffice 2>/dev/null); ec=$?
  assert_equal "LO xls 引擎 exit" 0 "$ec"
  "$LO_BIN" --headless --convert-to csv --outdir "$WORK/rt2" "$WORK/sheet-lo.xlsx" >/dev/null 2>&1
  if grep -q "alpha" "$WORK/rt2/sheet-lo.csv" 2>/dev/null; then report_pass; else report_fail "LO xls 内容（csv 回读）" "alpha" "缺失"; fi
  # WPS 别名 .et/.dps（同字节改名 → 魔数路径）
  cp "$WORK/sheet.xls" "$WORK/renamed.et"
  cp "$WORK/slides.ppt" "$WORK/renamed.dps"
  out=$("$NEW_CLI" office convert "$WORK/renamed.et" "$WORK/et.xlsx" 2>/dev/null)
  if echo "$out" | grep -q '"source_format":"xls(et)"'; then report_pass; else report_fail "et 别名" "xls(et)" "$out"; fi
  out=$("$NEW_CLI" office convert "$WORK/renamed.dps" "$WORK/dps.pptx" 2>/dev/null)
  if echo "$out" | grep -q '"source_format":"ppt(dps)"'; then report_pass; else report_fail "dps 别名" "ppt(dps)" "$out"; fi
  # 退化：目标与源同族不符（doc→xlsx）
  "$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/x.xlsx" >/dev/null 2>&1; assert_equal "跨族转换 exit" 1 "$?"
  # 扩展名与内容不符：按容器核对后拒绝（Go 报成功、转出一个装着表格的 docx），原有的输出文件不动
  cp "$WORK/sheet.xls" "$WORK/misnamed.doc"
  out=$("$NEW_CLI" office convert "$WORK/misnamed.doc" "$WORK/kept.docx" 2>/dev/null); ec=$?
  assert_equal "扩展名与内容不符 exit" 1 "$ec"
  if echo "$out" | grep -q "内容与扩展名不符"; then report_pass; else report_fail "内容与扩展名不符的文案" "内容与扩展名不符" "$out"; fi
  assert_equal "拒绝不符的文件时不动输出" "keep me" "$(cat "$WORK/kept.docx")"
  # 外部引擎同一个口径
  "$NEW_CLI" office convert "$WORK/misnamed.doc" "$WORK/lo-mis.docx" --try-libreoffice >/dev/null 2>&1; assert_equal "内容与扩展名不符（外部引擎）exit" 1 "$?"
  # mac 上没装 Office：表格报的是 Excel 没装（Go 把表格也交给 Word 的脚本）
  if [ "$(uname)" = Darwin ] && ! [ -d "/Applications/Microsoft Word.app" ]; then
    out=$("$NEW_CLI" office convert "$WORK/sheet.xls" "$WORK/ms.xlsx" --try-msoffice 2>/dev/null); ec=$?
    assert_equal "未装 Office 时表格 exit" 1 "$ec"
    if echo "$out" | grep -q "未检测到 Microsoft Excel"; then report_pass; else report_fail "未装 Office 的表格文案" "未检测到 Microsoft Excel" "$out"; fi
    # 优先级：两家都用不上，换内置引擎转出来（结果不带 engine 字段）
    out=$("$NEW_CLI" office convert "$WORK/legacy.doc" "$WORK/pr-suites.docx" --engine-priority msoffice,wps,builtin 2>"$WORK/pr-suites.log"); ec=$?
    assert_equal "套件都用不上时回退到内置 exit" 0 "$ec"
    if echo "$out" | grep -q '"engine"'; then report_fail "套件回退后不带 engine" "无 engine 字段" "$out"; else report_pass; fi
    if grep -q "跳过 Microsoft Office（未检测到 Microsoft Word" "$WORK/pr-suites.log" && grep -q "跳过 WPS（" "$WORK/pr-suites.log"; then report_pass; else report_fail "套件回退时的过程日志" "跳过 Microsoft Office…、跳过 WPS…" "$(cat "$WORK/pr-suites.log")"; fi
  fi
fi

# ── audio 命令族（音频与视频分家：码率/声道/采样率质量旗标）──
# audio compress 缺省 50%：256k 语料 → 重编码（非直拷）+ 体积真降
out=$("$NEW_CLI" audio compress "$WORK/audio-src.m4a" --output "$WORK/ac-half.m4a" 2>/dev/null); exit_code=$?
assert_equal "audio compress 缺省 exit" 0 "$exit_code"
if echo "$out" | grep -q '"action":"encode"'; then report_pass; else report_fail "audio compress 重编码" "encode" "$out"; fi
ac_half_size=$(stat -f%z "$WORK/ac-half.m4a")
ac_src_size=$(stat -f%z "$WORK/audio-src.m4a")
if [ "$ac_half_size" -lt "$((ac_src_size * 7 / 10))" ]; then report_pass; else report_fail "audio compress 体积降 <70%" "明显小于源" "$ac_half_size/$ac_src_size"; fi
ac_half_rate=$(ffprobe -v error -show_entries stream=bit_rate -of default=noprint_wrappers=1:nokey=1 "$WORK/ac-half.m4a" 2>/dev/null | head -1)
if [ "$ac_half_rate" -lt 200000 ]; then report_pass; else report_fail "audio compress 码率降 <200k" "≤200k 量级" "$ac_half_rate"; fi
# --bitrate 精确码率（旗标来源值，确定性断言）
out=$("$NEW_CLI" audio compress "$WORK/audio-src.m4a" --bitrate 64k --output "$WORK/ac-64.m4a" 2>/dev/null)
if echo "$out" | grep -q '"bitrate":64000'; then report_pass; else report_fail "audio compress --bitrate 64k" "64000" "$out"; fi
# --mono 单声道
"$NEW_CLI" audio compress "$WORK/audio-src.m4a" --bitrate 64k --mono --output "$WORK/ac-mono.m4a" >/dev/null 2>&1
ac_channels=$(ffprobe -v error -show_entries stream=channels -of default=noprint_wrappers=1:nokey=1 "$WORK/ac-mono.m4a" 2>/dev/null | head -1)
assert_equal "audio compress --mono 声道" "1" "$ac_channels"
# 目标≥原始 → 明确拒绝
out=$("$NEW_CLI" audio compress "$WORK/audio-src.m4a" --bitrate 320k --output "$WORK/ac-x.m4a" 2>/dev/null); exit_code=$?
assert_equal "audio compress 目标≥原始 exit" 1 "$exit_code"
if echo "$out" | grep -q '"is_success":false'; then report_pass; else report_fail "audio compress 拒绝 JSON" "is_success:false" "$out"; fi
# 无损格式按码率压不动（2026-12-10 起）：WAV → WAV 又没改声道 / 采样率 = 空转（Go 重编一遍、
# 体积不变，照样报成功和一个没生效的目标码率）——现在直说并指路、不留产物；改了声道就真变小
ffmpeg -y -v error -f lavfi -i "sine=frequency=440:duration=4" -af "aformat=channel_layouts=stereo" -c:a pcm_s16le "$WORK/lossless-src.wav"
out=$("$NEW_CLI" audio compress "$WORK/lossless-src.wav" --output "$WORK/lc-pointless.wav" 2>/dev/null); exit_code=$?
assert_equal "无损压无损 exit" 1 "$exit_code"
if echo "$out" | grep -q 'WAV 是无损格式，按码率压不下去' && echo "$out" | grep -q 'audio convert'; then report_pass; else report_fail "无损压不动的文案" "含 WAV 是无损格式 + audio convert" "$out"; fi
if [ ! -e "$WORK/lc-pointless.wav" ]; then report_pass; else report_fail "压不动不留产物" "无产物" "有产物"; fi
out=$("$NEW_CLI" audio compress "$WORK/lossless-src.wav" --mono --output "$WORK/lc-mono.wav" 2>/dev/null); exit_code=$?
assert_equal "无损源 --mono exit" 0 "$exit_code"
lc_channels=$(ffprobe -v error -show_entries stream=channels -of default=noprint_wrappers=1:nokey=1 "$WORK/lc-mono.wav" 2>/dev/null | head -1)
assert_equal "无损源 --mono 声道" "1" "$lc_channels"
# 无损编码器没吃过码率：顶层不出「目标码率」，流里报 0（Go 报一个没生效的计划码率）
if echo "$out" | grep -q '"audio":{"action":"encode","codec":"pcm_s16le","bitrate":0}' && ! echo "$out" | grep -q '"ratio":[0-9.eE-]*,"bitrate"'; then report_pass; else report_fail "无损产物不报目标码率" "流里 bitrate:0、顶层无 bitrate" "$out"; fi
out=$("$NEW_CLI" audio compress "$WORK/lossless-src.wav" --output "$WORK/lc.flac" 2>/dev/null); exit_code=$?
assert_equal "WAV 转 FLAC 压缩 exit" 0 "$exit_code"
if echo "$out" | grep -q '"codec":"flac"' && echo "$out" | grep -q '"bitrate":0' && ! echo "$out" | grep -q '"ratio":[0-9.eE-]*,"bitrate"'; then report_pass; else report_fail "WAV 转 FLAC：真转了、不报码率" "flac + 流里 bitrate:0 + 顶层无 bitrate" "$out"; fi
# convert 给无损产物带 --bitrate：同样不生效，直说（不再静默忽略）
out=$("$NEW_CLI" audio convert "$WORK/lossless-src.wav" "$WORK/lc-copy.wav" --bitrate 100k 2>/dev/null); exit_code=$?
assert_equal "无损产物带 --bitrate exit" 1 "$exit_code"
if echo "$out" | grep -q -- '--bitrate 对无损格式 WAV 不生效'; then report_pass; else report_fail "无损不吃码率的文案" "含 --bitrate 对无损格式 WAV 不生效" "$out"; fi
# audio convert 质量旗标全开：码率+采样率+声道同时生效
out=$("$NEW_CLI" audio convert "$WORK/audio-src.m4a" "$WORK/ac-conv.mp3" --bitrate 128k --sample-rate 22050 --mono 2>/dev/null); exit_code=$?
assert_equal "audio convert 旗标 exit" 0 "$exit_code"
if echo "$out" | grep -q '"bitrate":128000'; then report_pass; else report_fail "audio convert --bitrate 字段" "128000" "$out"; fi
ac_rate=$(ffprobe -v error -show_entries stream=sample_rate -of default=noprint_wrappers=1:nokey=1 "$WORK/ac-conv.mp3" 2>/dev/null | head -1)
assert_equal "audio convert --sample-rate 落地" "22050" "$ac_rate"
ac_ch=$(ffprobe -v error -show_entries stream=channels -of default=noprint_wrappers=1:nokey=1 "$WORK/ac-conv.mp3" 2>/dev/null | head -1)
assert_equal "audio convert --mono 落地" "1" "$ac_ch"
# audio info + 退化
out=$("$NEW_CLI" audio info "$WORK/audio-src.m4a" 2>/dev/null); exit_code=$?
assert_equal "audio info exit" 0 "$exit_code"
if echo "$out" | grep -q '"audio"'; then report_pass; else report_fail "audio info 字段" "audio" "$out"; fi
"$NEW_CLI" audio compress /nonexistent.m4a >/dev/null 2>&1; assert_equal "audio compress 不存在 exit" 1 "$?"
"$NEW_CLI" audio compress "$WORK/audio-src.m4a" --bitrate abc --output "$WORK/y.m4a" >/dev/null 2>&1; assert_equal "audio compress 非法码率 exit" 1 "$?"
"$NEW_CLI" audio --help >/dev/null 2>&1; assert_equal "audio --help exit" 0 "$?"

# ── 契约与退化 ──
"$NEW_CLI" media 2>/dev/null >/dev/null; assert_equal "media 无子命令 exit" 1 "$?"
"$NEW_CLI" media convert 不存在.mp4 out.mkv 2>/dev/null >/dev/null; assert_equal "输入不存在 exit" 1 "$?"
"$NEW_CLI" media convert "$WORK/src.mp4" 2>/dev/null >/dev/null; assert_equal "convert 缺参数 exit" 1 "$?"
out=$("$NEW_CLI" media compress "$WORK/src.mp4" --target-size 999zz --output "$WORK/x.mp4" 2>/dev/null); exit_code=$?
assert_equal "非法 target-size exit" 1 "$exit_code"
# --help 守卫
"$NEW_CLI" media --help >/dev/null 2>&1; assert_equal "media --help exit" 0 "$?"

rm -rf "$WORK"
# ---------- 汇总 ----------
echo
echo "媒体门禁：通过 $PASS_COUNT / 失败 $FAIL_COUNT"
[ "$FAIL_COUNT" -eq 0 ]
