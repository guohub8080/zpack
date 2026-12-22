//! 编排：convert / compress / 预设 / 变换 / bake / info——探测 → 决策 → 执行。
//! 过程日志经 [`LogFn`] 回调出去（`--quiet` 时传一个空回调）；错误经 [`EngineError`] 返回。

use crate::archive::EngineError;

use super::bake::plan_bake;
use super::decide::{
    Mode, audio_only_target_codec, audio_quality_active, decide, describe_streams,
    force_audio_encode,
};
use super::directives::{apply_directives, validate_codec};
use super::ffmpeg::{LogFn, execute};
use super::info::InfoReport;
use super::model::{ExecParams, ExecResult, Options};
use super::plan::{VIDEO_BITRATE_FLOOR, cap_to_source_bitrate, plan_compression};
use super::preset::{Preset, container_ext_of};
use super::probe::{self, ProbeResult};
use super::toolprocess::ToolRunner;
use super::transform::{TransformKind, bake_params, plan_transform};

/// 压缩超出目标时最多再编几次（每轮按超出的比例降码率）
const COMPRESS_RETRIES: usize = 2;

/// 转格式（尽量无损）：探测 → 决策矩阵 → 执行。正交指令叠加在决策上（需缩放 / 换码 → 强制全编）
pub fn convert(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    options: &Options,
    log: LogFn<'_>,
) -> Result<ExecResult, EngineError> {
    let probe = probe::probe(runner, input)?;
    let target_ext = container_ext_of(output);
    validate_codec(&options.codec, target_ext).map_err(EngineError::Message)?;
    let mut mode = decide(&probe, target_ext);
    let (mut params, needs_full) = apply_directives(
        &probe,
        &options.screen,
        &options.codec,
        ExecParams::default(),
    )
    .map_err(EngineError::Message)?;
    if needs_full && probe.video.is_some() {
        mode = Mode::Full;
    }
    // 音频质量旗标与高级编码选项贯穿：同格式 + 指定码率/CRF/两遍 = 强制重编码
    params.audio_bitrate = options.audio_bitrate;
    params.audio_mono = options.mono;
    params.audio_sample_rate = options.sample_rate;
    params.crf = options.crf;
    params.two_pass = options.two_pass;
    params.hwaccel = options.hwaccel.clone();
    let baked_kinds = apply_bake_option(&probe, options.bake, &mut params);
    if (options.crf.is_some() || options.two_pass || !baked_kinds.is_empty())
        && probe.video.is_some()
    {
        mode = Mode::Full;
    }
    if audio_quality_active(&params) {
        mode = force_audio_encode(mode, &probe);
    }
    if !baked_kinds.is_empty() {
        log(format!("同步烘焙显示元数据进像素: [{}]", baked_kinds.join(" ")));
    }
    log(format!(
        "决策: {}（{} → {target_ext}）",
        mode.as_str(),
        describe_streams(&probe)
    ));
    let mut result = execute(runner, input, output, mode, &probe, &params, log)?;
    result.mode = Some(mode);
    result.baked = baked_kinds;
    Ok(result)
}

/// 压缩：探测 → 源已达标就直拷贝 → 公式计划 → 全编。产出超出目标时按比例降视频码率重编
pub fn compress(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    target_bytes: i64,
    options: &Options,
    log: LogFn<'_>,
) -> Result<ExecResult, EngineError> {
    let probe = probe::probe(runner, input)?;
    compress_probed(runner, input, output, target_bytes, options, &probe, log)
}

/// 源已在目标之内：直拷贝（remux），一个比特都不重编
fn copy_as_already_fit(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    target_bytes: i64,
    probe: &ProbeResult,
    log: LogFn<'_>,
) -> Result<ExecResult, EngineError> {
    log(format!(
        "源 {} 字节已在目标 {target_bytes} 字节以内——直拷贝不重编",
        probe.size_bytes
    ));
    let mut result = execute(
        runner,
        input,
        output,
        Mode::Remux,
        probe,
        &ExecParams::default(),
        log,
    )?;
    result.mode = Some(Mode::Remux);
    result.already_fit = true;
    Ok(result)
}

/// 探测结果已在手上时的压缩（预设压缩省一次探测）。
///
/// 源已达标（不比目标大）时：没点名要缩放 / 换码、各路流又都放得进目标容器 → 直拷贝，不浪费
/// 画质（业界主流的「无损」语义；预设压缩与 `--target-size` 同在这一处判——此前只有预设路径
/// 这么判，裸目标比源大时照公式重编，一部小片子能被「压」大）。点了名要动画面 → 还是重编，
/// 但视频码率封顶在源码率
fn compress_probed(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    target_bytes: i64,
    options: &Options,
    probe: &ProbeResult,
    log: LogFn<'_>,
) -> Result<ExecResult, EngineError> {
    let target_ext = container_ext_of(output);
    validate_codec(&options.codec, target_ext).map_err(EngineError::Message)?;
    // 点名了缩放 / 换码、且与源不同，才需要动画面
    let (mut params, picture_changes) = apply_directives(
        probe,
        &options.screen,
        &options.codec,
        ExecParams::default(),
    )
    .map_err(EngineError::Message)?;
    let baked_kinds = apply_bake_option(probe, options.bake, &mut params);
    let already_within_target = probe.size_bytes <= target_bytes;
    if already_within_target
        && !picture_changes
        && baked_kinds.is_empty()
        && decide(probe, target_ext) == Mode::Remux
    {
        return copy_as_already_fit(runner, input, output, target_bytes, probe, log);
    }
    if !baked_kinds.is_empty() {
        log(format!("同步烘焙显示元数据进像素: [{}]", baked_kinds.join(" ")));
    }
    let source_audio_bitrate = probe.audio.as_ref().map_or(0, |audio| audio.bitrate);
    let plan = plan_compression(
        probe.size_bytes,
        probe.duration_seconds,
        source_audio_bitrate,
        target_bytes,
        probe.video.is_some(),
    )
    .map_err(EngineError::Message)?;
    params.video_bitrate = plan.video_bitrate;
    params.audio_bitrate = plan.audio_bitrate;
    params.crf = options.crf;
    params.two_pass = options.two_pass;
    params.hwaccel = options.hwaccel.clone();
    if already_within_target {
        // 目标比源大时公式给出的码率远高于源：封顶在源码率，不写更大的文件
        params.video_bitrate = cap_to_source_bitrate(
            params.video_bitrate,
            probe.video.as_ref().map_or(0, |video| video.bitrate),
        );
    }
    log(format!(
        "压缩计划: 目标 {} 字节 → 视频 {} bps + 音频 {} bps（{}）",
        plan.target_bytes, params.video_bitrate, params.audio_bitrate, plan.audio_action
    ));
    let mut result = execute(runner, input, output, Mode::Full, probe, &params, log)?;
    let mut retries = 0;
    while result.output_bytes > target_bytes
        && params.video_bitrate > VIDEO_BITRATE_FLOOR
        && retries < COMPRESS_RETRIES
    {
        // 实际超了多少就按比例降多少；降不动了（到编码器的有效下限）就到此为止
        let lowered = params.video_bitrate * target_bytes / result.output_bytes;
        if lowered < VIDEO_BITRATE_FLOOR || lowered >= params.video_bitrate {
            break;
        }
        log(format!(
            "产出 {} 字节超出目标 {target_bytes}——视频码率降到 {lowered} bps 重编",
            result.output_bytes
        ));
        params.video_bitrate = lowered;
        result = execute(runner, input, output, Mode::Full, probe, &params, log)?;
        retries += 1;
    }
    result.mode = Some(Mode::Full);
    result.baked = baked_kinds;
    Ok(result)
}

/// `--bake` 启用时，将可烤显示元数据（旋转 / SAR / VFR / HDR）叠加到单遍执行参数，避免二次重编
fn apply_bake_option(
    probe: &ProbeResult,
    bake_requested: bool,
    params: &mut ExecParams,
) -> Vec<String> {
    if !bake_requested || probe.video.is_none() {
        return Vec::new();
    }
    let plan = plan_bake(probe);
    if plan.kinds.is_empty() {
        return Vec::new();
    }
    params.rotation = probe.rotation;
    if params.scale_width == 0
        && params.scale_height == 0
        && plan.scale_width > 0
        && plan.scale_height > 0
    {
        params.scale_width = plan.scale_width;
        params.scale_height = plan.scale_height;
    }
    if !plan.lossy_filter.is_empty() {
        if params.video_filter.is_empty() {
            params.video_filter = plan.lossy_filter;
        } else {
            params.video_filter = format!("{},{}", params.video_filter, plan.lossy_filter);
        }
    }
    plan.kinds.iter().map(|kind| (*kind).to_string()).collect()
}

/// 体检：探测事实 + 压缩建议
pub fn info(runner: &ToolRunner, input: &str) -> Result<InfoReport, EngineError> {
    let probe = probe::probe(runner, input)?;
    Ok(super::info::build_info_report(&probe))
}

/// 预设转换：预设约束叠加决策矩阵（超码率 / 需缩放 → 强制全编）；`--codec` 叠在上面——
/// 换的码与源不同才重编（此前这个旗标在预设路径上被静默忽略：点名 hevc，出来的还是源编码）
pub fn convert_preset(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    preset: &Preset,
    codec: &str,
    log: LogFn<'_>,
) -> Result<ExecResult, EngineError> {
    convert_preset_with_bake(runner, input, output, preset, codec, false, log)
}

/// 预设转换（支持 `--bake` 单遍同步烘焙显示元数据）
pub fn convert_preset_with_bake(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    preset: &Preset,
    codec: &str,
    bake_requested: bool,
    log: LogFn<'_>,
) -> Result<ExecResult, EngineError> {
    let probe = probe::probe(runner, input)?;
    let target_ext = container_ext_of(output);
    if !target_ext.is_empty() && target_ext != preset.container {
        return Err(EngineError::Message(format!(
            "输出扩展名 .{target_ext} 与预设 {} 的容器 {} 不符",
            preset.name, preset.container
        )));
    }
    validate_codec(codec, target_ext).map_err(EngineError::Message)?;
    let mut mode = decide(&probe, &preset.container);
    let (params, preset_needs_full) =
        super::preset::apply_preset_to_params(preset, &probe, ExecParams::default());
    // `--codec` 与正交指令同一套判定
    let (mut params, codec_needs_full) =
        apply_directives(&probe, "", codec, params).map_err(EngineError::Message)?;
    let baked_kinds = apply_bake_option(&probe, bake_requested, &mut params);
    if (preset_needs_full || codec_needs_full || !baked_kinds.is_empty()) && probe.video.is_some() {
        mode = Mode::Full;
    }
    if !baked_kinds.is_empty() {
        log(format!("同步烘焙显示元数据进像素: [{}]", baked_kinds.join(" ")));
    }
    log(format!(
        "预设 {}（{}）决策: {}",
        preset.name,
        preset.note,
        mode.as_str()
    ));
    let mut result = execute(runner, input, output, mode, &probe, &params, log)?;
    result.mode = Some(mode);
    result.baked = baked_kinds;
    Ok(result)
}

/// 预设压缩：目标 = max_size_bytes；源已达标 → 直拷贝（remux）不重编——判定与 `--target-size`
/// 同在 [`compress_probed`] 一处
pub fn compress_preset(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    preset: &Preset,
    options: &Options,
    log: LogFn<'_>,
) -> Result<ExecResult, EngineError> {
    if preset.max_size_bytes <= 0 {
        return Err(EngineError::Message(format!(
            "预设 {} 未定义大小上限（max_size_bytes），不能用于 compress",
            preset.name
        )));
    }
    let probe = probe::probe(runner, input)?;
    compress_probed(
        runner,
        input,
        output,
        preset.max_size_bytes,
        options,
        &probe,
        log,
    )
}

/// 几何变换：旋转族在源无矩阵、容器兼容、未强制烤入时走零损写矩阵；否则烤入。mirror / flip 恒烤入
pub fn transform(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    kind: TransformKind,
    force_bake: bool,
    log: LogFn<'_>,
) -> Result<ExecResult, EngineError> {
    let probe = probe::probe(runner, input)?;
    if probe.video.is_none() {
        return Err(EngineError::Message(
            "输入无视频流，无法几何变换".to_string(),
        ));
    }
    let target_ext = container_ext_of(output);
    if target_ext.is_empty() || audio_only_target_codec(target_ext).is_some() {
        return Err(EngineError::Message(
            "变换命令需要视频容器输出（mp4/mkv/webm）".to_string(),
        ));
    }
    let plan = plan_transform(&probe, kind, target_ext, force_bake);
    if plan.matrix_mode {
        log(format!(
            "零损变换：写 display-matrix {}°（编码不变，秒级完成）",
            plan.matrix_angle
        ));
        // 视频原样拷；其余流照决策矩阵办（音频与容器不合就只重编音频）
        let params = ExecParams {
            write_matrix_angle: plan.matrix_angle,
            has_matrix_write: true,
            ..ExecParams::default()
        };
        let mut result = execute(
            runner,
            input,
            output,
            decide(&probe, target_ext),
            &probe,
            &params,
            log,
        )?;
        result.mode = Some(Mode::TransformMatrix);
        return Ok(result);
    }
    // 烤入路径：旋转族烤「净角度」（源旋转 + 命令增量——源矩阵随重编丢失，必须一并烤实）；
    // 镜像 = 源旋转烤实 + 镜像
    let params = bake_params(&probe, kind, &plan);
    if kind.is_mirror() {
        log(format!(
            "烤入变换：源旋转 {}° + {}（重编码）",
            probe.rotation, plan.filter
        ));
    } else {
        log(format!(
            "烤入变换：净角度 {}°（源 {}° + 命令增量，重编码）",
            params.rotation, probe.rotation
        ));
    }
    let mut result = execute(runner, input, output, Mode::Full, &probe, &params, log)?;
    result.mode = Some(Mode::TransformBake);
    Ok(result)
}

/// 显示元数据物理化：可烤的全部烤入；无可烤则按决策矩阵原样输出（幂等——行为正确且不再带显示元数据）
pub fn bake(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    log: LogFn<'_>,
) -> Result<ExecResult, EngineError> {
    let probe = probe::probe(runner, input)?;
    if probe.video.is_none() {
        return Err(EngineError::Message(
            "输入无视频流，无可烤元数据".to_string(),
        ));
    }
    let target_ext = container_ext_of(output);
    if audio_only_target_codec(target_ext).is_some() {
        return Err(EngineError::Message(
            "bake 需要视频容器输出（mp4/mkv/webm）".to_string(),
        ));
    }
    let plan = plan_bake(&probe);
    if plan.kinds.is_empty() {
        log("无可烤显示元数据（无旋转、方像素）——remux 直拷".to_string());
        let mut result = execute(
            runner,
            input,
            output,
            decide(&probe, target_ext),
            &probe,
            &ExecParams::default(),
            log,
        )?;
        result.mode = Some(Mode::Bake);
        result.baked = Vec::new();
        return Ok(result);
    }
    log(format!(
        "烤入: [{}]（rotation=transpose 无损重排；sar=缩放至显示尺寸+方像素）",
        plan.kinds.join(" ")
    ));
    let params = ExecParams {
        rotation: probe.rotation,
        scale_width: plan.scale_width,
        scale_height: plan.scale_height,
        video_filter: plan.lossy_filter,
        ..ExecParams::default()
    };
    let mut result = execute(runner, input, output, Mode::Full, &probe, &params, log)?;
    result.mode = Some(Mode::Bake);
    result.baked = plan.kinds.iter().map(|kind| kind.to_string()).collect();
    Ok(result)
}
