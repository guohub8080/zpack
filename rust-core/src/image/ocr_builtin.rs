//! 单文件内嵌纯 Rust 离线 OCR 推理后端（`rusto-core` + `rusto-nn` SIMD + `PP-OCRv5-mobile`）：
//! - 构建期由 `build.rs` 检查 `build_cli/ocr/prefix/ppocrv5-mobile/{det.mnn,rec.mnn,dict.txt}`，
//!   齐备时通过 `include_bytes!` / `include_str!` 直接静态嵌进单文件；
//! - 运行期通过 `rusto_nn::Model::from_bytes` 纯内存建图并懒加载常驻进程（不调 OCR 时零内存/耗时开销），
//!   **全程零外置文件、零磁盘释盘、零非系统动态库**。

use image::RgbaImage;

use crate::archive::EngineError;
use crate::image::ocr::OcrBox;

/// 内置引擎对外标识名
pub const BUILTIN_OCR_ENGINE: &str = "builtin-ppocrv5";

/// 内置权重型号名
pub const BUILTIN_OCR_MODEL: &str = "ppocrv5-mobile";

/// 当前二进制是否已静态内嵌 PP-OCRv5-mobile 权重
pub const fn is_embedded_available() -> bool {
    cfg!(has_embedded_ocr)
}

#[cfg(has_embedded_ocr)]
mod imp {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, OnceLock};

    use image::{DynamicImage, Rgb, RgbImage, RgbaImage};
    use rusto_core::ctc::CtcDecoder;
    use rusto_core::pipeline::OcrPipeline;
    use rusto_core::{
        ArrayD, CoreError, DetConfig, EngineConfig, GlobalConfig, InferenceSession, Mat,
        OcrRunOptions, RecConfig, RustO, Tensor, TextResult,
    };

    use crate::archive::EngineError;
    use crate::image::ocr::OcrBox;

    /// 静态内嵌的 PP-OCRv5-mobile 检测网络权重（MNN）
    const DET_MNN_BYTES: &[u8] = include_bytes!(env!("ZPACK_OCR_DET_PATH"));

    /// 静态内嵌的 PP-OCRv5-mobile 识别网络权重（MNN）
    const REC_MNN_BYTES: &[u8] = include_bytes!(env!("ZPACK_OCR_REC_PATH"));

    /// 静态内嵌的 PP-OCRv5 字符词表（覆盖简繁中文、英文、数字、日文假名与标点）
    const DICT_TEXT: &str = include_str!(env!("ZPACK_OCR_DICT_PATH"));

    /// 纯内存推理线程数上下限（兼顾多核吞吐与单次调用瞬时 CPU 占用）
    const MIN_INFER_THREADS: usize = 2;
    const MAX_INFER_THREADS: usize = 8;

    /// 懒加载的进程级内置 OCR 引擎单例（仅首次调用时花 ~7ms 初始化）
    static EMBEDDED_ENGINE: OnceLock<Result<Mutex<RustO>, String>> = OnceLock::new();

    /// 纯内存 MNN 推理会话（直接消费嵌入字节，零文件系统 I/O）
    #[derive(Clone)]
    struct InMemoryMnnSession {
        session: rusto_nn::Session<'static>,
        channels: usize,
    }

    impl InMemoryMnnSession {
        fn from_embedded_bytes(bytes: &[u8], threads: usize) -> Result<Self, CoreError> {
            rusto_nn::init_thread_pool(threads);
            let model = rusto_nn::Model::from_bytes(bytes.to_vec())
                .map_err(|err| CoreError::Model(err.to_string()))?;
            let channels = model.input_channels();
            let session = rusto_nn::Session::from_arc(Arc::new(model))
                .map_err(|err| CoreError::Model(err.to_string()))?;
            Ok(Self { session, channels })
        }
    }

    impl InferenceSession for InMemoryMnnSession {
        fn run(&mut self, input: ArrayD<f32>) -> Result<ArrayD<f32>, CoreError> {
            let shape: Vec<usize> = input.shape().to_vec();
            let expected_len: usize = shape.iter().product();
            let (raw_vec, offset) = input.into_raw_vec_and_offset();
            let data = match offset {
                None => raw_vec,
                Some(0) if raw_vec.len() == expected_len => raw_vec,
                Some(off) if off + expected_len <= raw_vec.len() => {
                    raw_vec[off..off + expected_len].to_vec()
                }
                _ => raw_vec,
            };
            let mnn_tensor =
                rusto_nn::Tensor::from_floats(&shape, data, rusto_nn::TensorLayout::NCHW);
            let out_tensor = self
                .session
                .run_single(&mnn_tensor)
                .map_err(|err| CoreError::Model(err.to_string()))?;
            let out_shape = out_tensor.shape().to_vec();
            Ok(Tensor::from_data(&out_shape, out_tensor.into_f32_vec()))
        }

        fn run_all(
            &mut self,
            input: ArrayD<f32>,
        ) -> Result<HashMap<String, ArrayD<f32>>, CoreError> {
            let shape: Vec<usize> = input.shape().to_vec();
            let expected_len: usize = shape.iter().product();
            let (raw_vec, offset) = input.into_raw_vec_and_offset();
            let data = match offset {
                None => raw_vec,
                Some(0) if raw_vec.len() == expected_len => raw_vec,
                Some(off) if off + expected_len <= raw_vec.len() => {
                    raw_vec[off..off + expected_len].to_vec()
                }
                _ => raw_vec,
            };
            let mnn_tensor =
                rusto_nn::Tensor::from_floats(&shape, data, rusto_nn::TensorLayout::NCHW);
            let in_name = self
                .session
                .model()
                .input_names()
                .first()
                .map(String::as_str)
                .unwrap_or("x");
            let outputs = self
                .session
                .run(&[(in_name, &mnn_tensor)])
                .map_err(|err| CoreError::Model(err.to_string()))?;
            let mut results = HashMap::with_capacity(outputs.len());
            for (name, out_tensor) in outputs {
                let out_shape = out_tensor.shape().to_vec();
                results.insert(name, Tensor::from_data(&out_shape, out_tensor.into_f32_vec()));
            }
            Ok(results)
        }

        fn run_with_inputs(
            &mut self,
            inputs: HashMap<String, ArrayD<f32>>,
        ) -> Result<HashMap<String, ArrayD<f32>>, CoreError> {
            let mut owned = Vec::with_capacity(inputs.len());
            for (name, arr) in &inputs {
                owned.push((
                    name.clone(),
                    rusto_nn::Tensor::from_floats(
                        arr.shape(),
                        arr.as_slice().to_vec(),
                        rusto_nn::TensorLayout::NCHW,
                    ),
                ));
            }
            let refs: Vec<(&str, &rusto_nn::Tensor)> = owned
                .iter()
                .map(|(name, tensor)| (name.as_str(), tensor))
                .collect();
            let outputs = self
                .session
                .run(&refs)
                .map_err(|err| CoreError::Model(err.to_string()))?;
            let mut results = HashMap::with_capacity(outputs.len());
            for (name, out_tensor) in outputs {
                let out_shape = out_tensor.shape().to_vec();
                if let Some(floats) = out_tensor.as_floats() {
                    results.insert(name, Tensor::from_data(&out_shape, floats.to_vec()));
                } else if let Some(ints) = out_tensor.as_ints() {
                    let floats: Vec<f32> = ints.iter().map(|&val| val as f32).collect();
                    results.insert(name, Tensor::from_data(&out_shape, floats));
                }
            }
            Ok(results)
        }

        fn input_channels(&self) -> usize {
            self.channels
        }

        fn try_clone(&self) -> Option<Box<dyn InferenceSession>> {
            Some(Box::new(self.clone()))
        }
    }

    fn init_embedded_engine() -> Result<Mutex<RustO>, String> {
        let threads = std::thread::available_parallelism()
            .map(|count| count.get().clamp(MIN_INFER_THREADS, MAX_INFER_THREADS))
            .unwrap_or(4);
        let det_session = InMemoryMnnSession::from_embedded_bytes(DET_MNN_BYTES, threads)
            .map_err(|err| format!("加载内置 OCR 检测模型失败: {err}"))?;
        let rec_session = InMemoryMnnSession::from_embedded_bytes(REC_MNN_BYTES, threads)
            .map_err(|err| format!("加载内置 OCR 识别模型失败: {err}"))?;
        let decoder = CtcDecoder::from_string(DICT_TEXT);

        let mut det_cfg = DetConfig::ppv5(PathBuf::from("embedded-det.mnn"));
        det_cfg.engine_cfg = EngineConfig {
            intra_op_num_threads: threads as i32,
            ..EngineConfig::default()
        };
        let rec_cfg = RecConfig::ppv5(PathBuf::from("embedded-rec.mnn"), None);
        let global_cfg = GlobalConfig {
            return_word_box: true,
            ..GlobalConfig::default()
        };
        let mut pipeline = OcrPipeline::new(
            Box::new(det_session),
            Box::new(rec_session),
            decoder,
            global_cfg,
        )
        .with_det_config(det_cfg);
        pipeline.rec_batch_num = rec_cfg.rec_batch_num.max(1) as usize;
        pipeline.max_rec_workers = rec_cfg.max_rec_workers;
        Ok(Mutex::new(RustO { pipeline }))
    }

    /// 将 RGBA8 图像按纯白底色混合转成 RGB8，避免透明 PNG 上的深色字在直接丢 Alpha 后变成黑底黑字
    fn rgba_to_white_composited_rgb(pixels: &RgbaImage) -> RgbImage {
        let (width, height) = pixels.dimensions();
        let mut rgb = RgbImage::new(width, height);
        for (px, py, src) in pixels.enumerate_pixels() {
            let alpha = u16::from(src.0[3]);
            let out = if alpha == 255 {
                Rgb([src.0[0], src.0[1], src.0[2]])
            } else if alpha == 0 {
                Rgb([255, 255, 255])
            } else {
                let inv = 255 - alpha;
                let blend = |ch: u8| -> u8 { ((u16::from(ch) * alpha + 255 * inv) / 255) as u8 };
                Rgb([blend(src.0[0]), blend(src.0[1]), blend(src.0[2])])
            };
            rgb.put_pixel(px, py, out);
        }
        rgb
    }

    fn text_result_to_ocr_box(
        item: &TextResult,
        img_w: u32,
        img_h: u32,
        is_line: bool,
    ) -> Option<OcrBox> {
        let clean = item.text.trim();
        if clean.is_empty() || img_w == 0 || img_h == 0 {
            return None;
        }
        let raw_x = item.frame.left.max(0.0).floor() as u32;
        let raw_y = item.frame.top.max(0.0).floor() as u32;
        let x = raw_x.min(img_w.saturating_sub(1));
        let y = raw_y.min(img_h.saturating_sub(1));
        let raw_w = item.frame.width.max(1.0).ceil() as u32;
        let raw_h = item.frame.height.max(1.0).ceil() as u32;
        let width = raw_w.min(img_w.saturating_sub(x)).max(1);
        let height = raw_h.min(img_h.saturating_sub(y)).max(1);
        Some(OcrBox {
            text: clean.to_string(),
            x,
            y,
            width,
            height,
            is_line,
        })
    }

    pub fn recognize(pixels: &RgbaImage) -> Result<(Vec<String>, Vec<OcrBox>), EngineError> {
        let (img_w, img_h) = pixels.dimensions();
        if img_w == 0 || img_h == 0 {
            return Ok((Vec::new(), Vec::new()));
        }
        let engine_lock = match EMBEDDED_ENGINE.get_or_init(init_embedded_engine) {
            Ok(lock) => lock,
            Err(err) => return Err(EngineError::Message(err.clone())),
        };
        let mut engine = engine_lock
            .lock()
            .map_err(|_| EngineError::Message("内置 OCR 引擎锁异常中断".to_string()))?;

        let rgb = rgba_to_white_composited_rgb(pixels);
        let mat = Mat::new(DynamicImage::ImageRgb8(rgb));
        let line_opts = OcrRunOptions::default().as_lines();
        let word_opts = OcrRunOptions::default().as_words();

        let output = engine
            .run_on_mat_with_options(&mat, &line_opts)
            .map_err(|err| EngineError::Message(format!("内置 PP-OCRv5 离线识字失败: {err}")))?;

        let line_results = output.to_text_results_with_options(&line_opts);
        let word_results = output.to_text_results_with_options(&word_opts);

        let mut lines = Vec::with_capacity(line_results.len());
        let mut boxes = Vec::with_capacity(line_results.len() + word_results.len());

        for item in &word_results {
            if let Some(word_box) = text_result_to_ocr_box(item, img_w, img_h, false) {
                boxes.push(word_box);
            }
        }
        for item in &line_results {
            if let Some(line_box) = text_result_to_ocr_box(item, img_w, img_h, true) {
                lines.push(line_box.text.clone());
                boxes.push(line_box);
            }
        }
        Ok((lines, boxes))
    }
}

/// 使用静态内嵌的 PP-OCRv5-mobile 对内存 RGBA8 图像执行纯 Rust 离线识字
pub fn recognize_rgba_builtin(
    pixels: &RgbaImage,
) -> Result<(Vec<String>, Vec<OcrBox>), EngineError> {
    #[cfg(has_embedded_ocr)]
    {
        imp::recognize(pixels)
    }
    #[cfg(not(has_embedded_ocr))]
    {
        let _ = pixels;
        Err(EngineError::Message(
            "当前构建未内嵌 PP-OCRv5 离线模型（请先执行 build_cli/ocr/fetch_models.sh 后重新编译）"
                .to_string(),
        ))
    }
}
