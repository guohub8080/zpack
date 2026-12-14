//! HEIF 系容器（heic / heif / avif）的主条目属性：尺寸 `ispe` 与旋转 `irot`。
//!
//! HEIF 把这些记在主条目的属性里：`meta` → `iprp` → `ipco` 是属性清单，`ipma` 把属性按下标关联到条目，
//! `pitm` 指出主条目。EXIF 那张方向表不归这里管。
//!
//! 为什么自己读，不问 ffprobe：
//! - `irot`：ffmpeg 的自动旋转认它，ffprobe 却不把它报成 display matrix 侧数据（实测）。解码时关掉自动旋转
//!   （输出尺寸恒等于像素自己的尺寸），方向交给图片引擎的定向逻辑，`image info` 也据此报观看态尺寸
//! - `ispe`：多块拼成的大图（iPhone 的大照片、sips 给大图造的 HEIC 都是这样）ffprobe 把流尺寸报成
//!   第一块瓦片的（实测 1300×1700 报成 512×512），按它算字节数就对不上；主条目的 `ispe` 才是整张图的尺寸
//!
//! 镜像属性 `imir` 不认（ffmpeg 自己也忽略它）。
//!
//! 另外找 alpha 辅助图：AVIF / HEIC 的透明通道是另一个单通道的条目（带 `auxC` 属性、经 `iref` 的 `auxl`
//! 引用挂在主条目上），ffmpeg 把它列成第二条视频流、并不会自己并到像素上——不并的话透明通道静默丢失。

/// 盒头的字节数：长度 4 + 类型 4
const BOX_HEADER_BYTES: usize = 8;

/// 长度记成 1 时，真实长度另占 8 字节
const LARGE_BOX_HEADER_BYTES: usize = 16;

/// FullBox 的 version + flags
const FULL_BOX_PREFIX_BYTES: usize = 4;

/// 盒子里 32 位的计数（条目数）
const COUNT_BYTES: usize = 4;

/// 一个盒子：类型与正文的字节范围
#[derive(Clone, Copy)]
struct BoxSpan<'a> {
    kind: &'a [u8],
    body: Span,
}

/// 文件里的一段字节范围 `[start, end)`
#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
}

impl Span {
    /// 这一段在文件里的字节
    fn slice<'a>(&self, data: &'a [u8]) -> Option<&'a [u8]> {
        data.get(self.start..self.end)
    }
}

/// 主条目的属性（读不到的那一样是 None）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PrimaryItem {
    /// `ispe` 的宽高（整张图的尺寸，没折算方向）
    pub extent: Option<(u32, u32)>,
    /// `irot` 的角度（逆时针 90° 的个数：1 / 2 / 3）
    pub rotation_angle: Option<u8>,
    /// alpha 辅助图的 `ispe` 宽高（不透明的图是 None）
    pub alpha_extent: Option<(u32, u32)>,
}

impl PrimaryItem {
    /// 方向折成 EXIF Orientation 值；没有 `irot` 是 1
    pub fn orientation(self) -> u8 {
        self.rotation_angle.map_or(1, exif_orientation)
    }
}

/// 逐个列出 `[start, end)` 里的盒子；遇到长度越界的盒子就停（文件截断，或根本不是这个格式）
fn boxes(data: &[u8], start: usize, end: usize) -> Vec<BoxSpan<'_>> {
    let mut spans = Vec::new();
    let mut offset = start;
    while offset + BOX_HEADER_BYTES <= end {
        let size = u32::from_be_bytes(data[offset..offset + 4].try_into().expect("恰好 4 字节"));
        let kind = &data[offset + 4..offset + BOX_HEADER_BYTES];
        let (header, size) = match size {
            1 => {
                if offset + LARGE_BOX_HEADER_BYTES > end {
                    break;
                }
                let large = u64::from_be_bytes(
                    data[offset + 8..offset + LARGE_BOX_HEADER_BYTES]
                        .try_into()
                        .expect("恰好 8 字节"),
                );
                let Some(size) = usize::try_from(large)
                    .ok()
                    .filter(|size| *size >= LARGE_BOX_HEADER_BYTES)
                else {
                    break;
                };
                (LARGE_BOX_HEADER_BYTES, size)
            }
            // 长度 0 = 一直到末尾
            0 => (BOX_HEADER_BYTES, end - offset),
            size => (BOX_HEADER_BYTES, size as usize),
        };
        if size < header || offset.saturating_add(size) > end {
            break;
        }
        spans.push(BoxSpan {
            kind,
            body: Span {
                start: offset + header,
                end: offset + size,
            },
        });
        offset += size;
    }
    spans
}

/// `data` 里 `[start, end)` 范围内的第一个这种类型的盒子
fn find<'a>(data: &'a [u8], start: usize, end: usize, kind: &[u8]) -> Option<BoxSpan<'a>> {
    boxes(data, start, end)
        .into_iter()
        .find(|span| span.kind == kind)
}

/// 大端整数（2 或 4 字节）
fn big_endian(raw: &[u8]) -> Option<u32> {
    match raw {
        [first, second] => Some(u32::from(u16::from_be_bytes([*first, *second]))),
        [first, second, third, fourth] => {
            Some(u32::from_be_bytes([*first, *second, *third, *fourth]))
        }
        _ => None,
    }
}

/// 主条目的尺寸与旋转；不是 HEIF 容器（没有 meta / pitm / iprp）返回 None
pub(crate) fn primary_item(data: &[u8]) -> Option<PrimaryItem> {
    let meta = find(data, 0, data.len(), b"meta")?;
    let items = (meta.body.start + FULL_BOX_PREFIX_BYTES)..meta.body.end;
    if items.is_empty() {
        return None;
    }
    let primary_id = primary_item_id(data, find(data, items.start, items.end, b"pitm")?)?;
    let properties = find(data, items.start, items.end, b"iprp")?;
    let catalog = find(data, properties.body.start, properties.body.end, b"ipco")?;
    let associations = find(data, properties.body.start, properties.body.end, b"ipma")?;
    let mut found = PrimaryItem {
        extent: None,
        rotation_angle: None,
        alpha_extent: None,
    };
    for index in associated_indexes(data, associations, primary_id) {
        let Some(property) = property_at(data, catalog, index) else {
            continue;
        };
        let Some(body) = property.body.slice(data) else {
            continue;
        };
        match property.kind {
            // 关联了多个时以最后一个为准
            b"ispe" => found.extent = extent_of(data, property).or(found.extent),
            b"irot" => {
                if let [angle] = body {
                    found.rotation_angle = Some(angle & 0b11);
                }
            }
            _ => {}
        }
    }
    found.alpha_extent = alpha_extent(
        data,
        items.start,
        items.end,
        primary_id,
        catalog,
        associations,
    );
    Some(found)
}

/// alpha 的 `auxC` 里的 URN：libavif 现在的写法（`urn:mpeg:mpegB:cicp:systems:auxiliary:alpha`）
const ALPHA_URN_CURRENT: &[u8] = b"auxiliary:alpha";

/// alpha 的 `auxC` 里的 URN：旧的写法（`urn:mpeg:mpegHevc:2015:auxid:1`）
const ALPHA_URN_LEGACY: &[u8] = b"auxid:1";

/// alpha 辅助图的尺寸：一条 `auxl`（辅助于）引用指向主条目、自己带 `auxC` 属性且那是个 alpha 的条目。
/// 深度图这类别的辅助图带的是别的 URN，不算
fn alpha_extent(
    data: &[u8],
    items_start: usize,
    items_end: usize,
    primary_id: u32,
    catalog: BoxSpan<'_>,
    associations: BoxSpan<'_>,
) -> Option<(u32, u32)> {
    let references = find(data, items_start, items_end, b"iref")?;
    let reference_body = references.body.slice(data)?;
    // version 0 起条目号占 2 字节，version 1 起占 4 字节
    let id_bytes = if reference_body.first() == Some(&0) {
        2
    } else {
        4
    };
    let alpha_item = boxes(
        data,
        references.body.start + FULL_BOX_PREFIX_BYTES,
        references.body.end,
    )
    .into_iter()
    .filter(|reference| reference.kind == b"auxl")
    .filter_map(|reference| reference_targets(data, reference, id_bytes))
    .find(|(from, targets)| {
        targets.contains(&primary_id) && is_alpha_item(data, *from, catalog, associations)
    })
    .map(|(from, _)| from)?;
    // 尺寸取它自己关联的最后一个 `ispe`
    associated_indexes(data, associations, alpha_item)
        .into_iter()
        .filter_map(|index| property_at(data, catalog, index))
        .filter(|property| property.kind == b"ispe")
        .filter_map(|property| extent_of(data, property))
        .next_back()
}

/// 属性清单（`ipco`）里第 `index` 个属性（从 1 起）
fn property_at<'a>(data: &'a [u8], catalog: BoxSpan<'a>, index: usize) -> Option<BoxSpan<'a>> {
    boxes(data, catalog.body.start, catalog.body.end)
        .into_iter()
        .nth(index - 1)
}

/// `iref` 里的一条引用：从哪个条目、指向哪几个
fn reference_targets(
    data: &[u8],
    reference: BoxSpan<'_>,
    id_bytes: usize,
) -> Option<(u32, Vec<u32>)> {
    let body = reference.body.slice(data)?;
    let from = big_endian(body.get(..id_bytes)?)?;
    let count = usize::try_from(big_endian(body.get(id_bytes..id_bytes + 2)?)?).ok()?;
    let targets = body
        .get(id_bytes + 2..)?
        .chunks_exact(id_bytes)
        .take(count)
        .filter_map(big_endian)
        .collect();
    Some((from, targets))
}

/// 条目带 `auxC` 属性、URN 是 alpha 的
fn is_alpha_item(data: &[u8], item: u32, catalog: BoxSpan<'_>, associations: BoxSpan<'_>) -> bool {
    associated_indexes(data, associations, item)
        .into_iter()
        .any(|index| {
            property_at(data, catalog, index).is_some_and(|property| {
                property.kind == b"auxC"
                    && contains_any(
                        property.body.slice(data).unwrap_or_default(),
                        &[ALPHA_URN_CURRENT, ALPHA_URN_LEGACY],
                    )
            })
        })
}

/// 字节里有没有这几段中的任意一段
fn contains_any(haystack: &[u8], needles: &[&[u8]]) -> bool {
    needles.iter().any(|needle| {
        haystack
            .windows(needle.len())
            .any(|window| window == *needle)
    })
}

/// `ispe` 盒子（FullBox：version + flags、宽、高）的宽高
fn extent_of(data: &[u8], property: BoxSpan<'_>) -> Option<(u32, u32)> {
    let body = property.body.slice(data)?;
    let width = body
        .get(4..8)
        .and_then(big_endian)
        .filter(|value| *value > 0)?;
    let height = body
        .get(8..12)
        .and_then(big_endian)
        .filter(|value| *value > 0)?;
    Some((width, height))
}

/// `pitm`（主条目）盒子里的条目号
fn primary_item_id(data: &[u8], pitm: BoxSpan<'_>) -> Option<u32> {
    let body = pitm.body.slice(data)?;
    // version 0 起条目号占 2 字节，version 1 起占 4 字节
    match body.first()? {
        0 => big_endian(body.get(4..6)?),
        1 => big_endian(body.get(4..8)?),
        _ => None,
    }
}

/// `ipma` 里关联到 `item` 的属性下标（`ipco` 里的序号，从 1 起）
fn associated_indexes(data: &[u8], ipma: BoxSpan<'_>, item: u32) -> Vec<usize> {
    let Some(body) = ipma.body.slice(data) else {
        return Vec::new();
    };
    let (Some(version), Some(flags)) = (body.first().copied(), body.get(3).copied()) else {
        return Vec::new();
    };
    // flags 的最低位为 1 时下标占 15 个位（最高位是 essential 标记），否则占 7 个
    let wide = flags & 1 == 1;
    let id_bytes = if version < 1 { 2 } else { 4 };
    let Some(entry_count) = body.get(4..8).and_then(big_endian) else {
        return Vec::new();
    };
    // version + flags 之后是 4 字节的条目数
    let mut cursor = FULL_BOX_PREFIX_BYTES + COUNT_BYTES;
    let mut indexes = Vec::new();
    for _ in 0..entry_count {
        let Some(id) = body.get(cursor..cursor + id_bytes).and_then(big_endian) else {
            break;
        };
        cursor += id_bytes;
        let Some(association_count) = body.get(cursor).copied() else {
            break;
        };
        cursor += 1;
        for _ in 0..association_count {
            let step = if wide { 2 } else { 1 };
            let Some(raw) = body.get(cursor..cursor + step) else {
                return indexes;
            };
            cursor += step;
            if id != item {
                continue;
            }
            // 最高位是 essential 标记，其余是下标；下标 0 表示「去掉继承来的这个属性」
            let index = match raw {
                [single] => usize::from(single & 0x7F),
                [high, low] => usize::from(u16::from_be_bytes([high & 0x7F, *low])),
                _ => continue,
            };
            if index > 0 {
                indexes.push(index);
            }
        }
    }
    indexes
}

/// `irot` 角度 → EXIF Orientation 值（两者都表示「存储的图要转多少才正」）：逆时针 90° 是 8，180° 是 3，270° 是 6
pub(crate) fn exif_orientation(rotation_angle: u8) -> u8 {
    match rotation_angle & 0b11 {
        1 => 8,
        2 => 3,
        3 => 6,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 拼一个盒子：4 字节长度 + 类型 + 正文
    fn simple_box(kind: &[u8], body: &[u8]) -> Vec<u8> {
        let size = u32::try_from(BOX_HEADER_BYTES + body.len()).expect("盒子不长");
        let mut bytes = Vec::with_capacity(BOX_HEADER_BYTES + body.len());
        bytes.extend_from_slice(&size.to_be_bytes());
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(body);
        bytes
    }

    /// `ispe` 盒子：宽 × 高
    fn ispe(width: u32, height: u32) -> Vec<u8> {
        let mut body = vec![0; FULL_BOX_PREFIX_BYTES];
        body.extend_from_slice(&width.to_be_bytes());
        body.extend_from_slice(&height.to_be_bytes());
        simple_box(b"ispe", &body)
    }

    /// `pitm`：主条目号。version 0 占 2 字节，version 1 占 4 字节
    fn pitm(item: u32) -> Vec<u8> {
        let version = u8::from(item > u32::from(u16::MAX));
        let id_bytes = if version == 0 { 2 } else { 4 };
        let mut body = vec![version, 0, 0, 0];
        body.extend_from_slice(&item.to_be_bytes()[4 - id_bytes..]);
        simple_box(b"pitm", &body)
    }

    /// `ipma`：一个条目，关联到给出的属性下标。`flags` 的最低位为 1 时每个下标占 2 字节，否则占 1 字节
    fn ipma(item: u32, indexes: &[u8], flags: u8) -> Vec<u8> {
        let version = u8::from(item > u32::from(u16::MAX));
        let id_bytes = if version == 0 { 2 } else { 4 };
        let mut body = vec![version, 0, 0, flags, 0, 0, 0, 1];
        body.extend_from_slice(&item.to_be_bytes()[4 - id_bytes..]);
        body.push(u8::try_from(indexes.len()).expect("关联不多"));
        for index in indexes {
            if flags & 1 == 1 {
                body.extend_from_slice(&(0x8000 | u16::from(*index)).to_be_bytes());
            } else {
                body.push(0x80 | index);
            }
        }
        simple_box(b"ipma", &body)
    }

    /// 一套 HEIF 的属性结构：`pitm` 指向 `item`，`ipco` 里依次是 ispe(320×240)、irot、hvcC、ispe(640×480)，
    /// `ipma` 把给出的那几个关联到 `owner` 上
    fn heif_meta(irot_body: &[u8], item: u32, owner: u32, flags: u8, associated: &[u8]) -> Vec<u8> {
        let catalog = simple_box(
            b"ipco",
            &[
                ispe(320, 240),
                simple_box(b"irot", irot_body),
                simple_box(b"hvcC", &[0xAA; 4]),
                ispe(640, 480),
            ]
            .concat(),
        );
        let associations = ipma(owner, associated, flags);
        let properties = simple_box(b"iprp", &[catalog, associations].concat());
        simple_box(b"meta", &[vec![0; 4], pitm(item), properties].concat())
    }

    fn heic_file(irot_body: &[u8], flags: u8) -> Vec<u8> {
        [
            simple_box(b"ftyp", b"heic"),
            heif_meta(irot_body, 1, 1, flags, &[1, 2, 3]),
        ]
        .concat()
    }

    #[test]
    fn extent_and_rotation_follow_the_primary_item() {
        for (angle, expected) in [(0u8, Some(0u8)), (1, Some(1)), (2, Some(2)), (3, Some(3))] {
            assert_eq!(
                primary_item(&heic_file(&[angle], 0)),
                Some(PrimaryItem {
                    extent: Some((320, 240)),
                    rotation_angle: expected,
                    alpha_extent: None,
                }),
                "irot 角度 {angle}"
            );
        }
    }

    #[test]
    fn angle_is_read_from_the_low_bits() {
        // 高 6 位保留位里有杂物也不影响
        assert_eq!(
            primary_item(&heic_file(&[0b1111_1101], 0))
                .unwrap()
                .rotation_angle,
            Some(1)
        );
    }

    #[test]
    fn the_last_associated_extent_wins() {
        let meta = heif_meta(&[0], 1, 1, 0, &[1, 4, 2]);
        assert_eq!(primary_item(&meta).unwrap().extent, Some((640, 480)));
    }

    #[test]
    fn wide_indexes_are_understood() {
        assert_eq!(
            primary_item(&heic_file(&[3], 1)),
            Some(PrimaryItem {
                extent: Some((320, 240)),
                rotation_angle: Some(3),
                alpha_extent: None,
            })
        );
    }

    #[test]
    fn four_byte_item_ids_are_understood() {
        // version 1 的 pitm 与 ipma：条目号占 4 字节（条目号超出 16 位时用）
        let meta = heif_meta(&[2], 0x1_0001, 0x1_0001, 0, &[1, 2]);
        assert_eq!(
            primary_item(&meta),
            Some(PrimaryItem {
                extent: Some((320, 240)),
                rotation_angle: Some(2),
                alpha_extent: None,
            })
        );
    }

    #[test]
    fn missing_properties_are_none() {
        assert_eq!(
            primary_item(&heif_meta(&[1], 1, 1, 0, &[3])),
            Some(PrimaryItem {
                extent: None,
                rotation_angle: None,
                alpha_extent: None,
            })
        );
    }

    #[test]
    fn other_items_do_not_count() {
        // 属性挂在条目 2 上，主条目是 1：都不算
        assert_eq!(
            primary_item(&heif_meta(&[1], 1, 2, 0, &[1, 2])),
            Some(PrimaryItem {
                extent: None,
                rotation_angle: None,
                alpha_extent: None,
            })
        );
    }

    #[test]
    fn non_heif_bytes_are_none_not_a_panic() {
        for data in [
            Vec::new(),
            b"not really heic".to_vec(),
            // 只有 meta 的壳，里面没有 pitm
            simple_box(b"meta", &[0; 4]),
            // 长度越界的盒子
            vec![0, 0, 0x7F, 0, b'm', b'e', b't', b'a', 0, 0],
            // 大长度标记但字节数不够
            vec![0, 0, 0, 1, b'm', b'e', b't', b'a', 0, 0],
        ] {
            assert_eq!(primary_item(&data), None, "{data:?}");
        }
    }

    /// 带辅助图的属性结构：条目 1 是主图（ispe 320×240、av1C），条目 2 是辅助图（ispe 320×240、`auxC` 里写着
    /// `urn`），`reference_kind` 的引用从条目 2 指向 `target`
    fn heif_meta_with_auxiliary(reference_kind: &[u8], target: u32, urn: &[u8]) -> Vec<u8> {
        let catalog = simple_box(
            b"ipco",
            &[
                ispe(320, 240),
                simple_box(b"av1C", &[0x81; 4]),
                ispe(320, 240),
                simple_box(b"auxC", &[vec![0; 4], urn.to_vec(), vec![0]].concat()),
            ]
            .concat(),
        );
        let mut associations = vec![0, 0, 0, 0, 0, 0, 0, 2];
        for (item, indexes) in [(1u32, &[1u8, 2][..]), (2, &[3, 4])] {
            associations.extend_from_slice(&item.to_be_bytes()[2..]);
            associations.push(u8::try_from(indexes.len()).expect("关联不多"));
            associations.extend_from_slice(indexes);
        }
        let reference = [vec![0, 2, 0, 1], target.to_be_bytes()[2..].to_vec()].concat();
        let references = simple_box(
            b"iref",
            &[vec![0; 4], simple_box(reference_kind, &reference)].concat(),
        );
        simple_box(
            b"meta",
            &[
                vec![0; 4],
                pitm(1),
                references,
                simple_box(
                    b"iprp",
                    &[catalog, simple_box(b"ipma", &associations)].concat(),
                ),
            ]
            .concat(),
        )
    }

    /// alpha 辅助图：`auxl` 引用指向主条目、`auxC` 的 URN 是 alpha 的（新旧两种写法都认），尺寸取它自己的 `ispe`
    #[test]
    fn alpha_auxiliary_image_is_found() {
        for urn in [
            &b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha"[..],
            &b"urn:mpeg:mpegHevc:2015:auxid:1"[..],
        ] {
            let meta = heif_meta_with_auxiliary(b"auxl", 1, urn);
            let primary = primary_item(&meta).expect("认得出主条目");
            assert_eq!(primary.extent, Some((320, 240)), "{urn:?}");
            assert_eq!(primary.alpha_extent, Some((320, 240)), "{urn:?}");
        }
    }

    /// 别的辅助图（深度图）、没挂在主条目上的、引用类型不是 `auxl` 的，都不算 alpha
    #[test]
    fn other_auxiliary_images_are_not_alpha() {
        let alpha = &b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha"[..];
        for meta in [
            heif_meta_with_auxiliary(b"auxl", 1, b"urn:mpeg:mpegB:cicp:systems:auxiliary:depth"),
            heif_meta_with_auxiliary(b"auxl", 7, alpha),
            heif_meta_with_auxiliary(b"thmb", 1, alpha),
            heif_meta_with_auxiliary(b"auxl", 1, b""),
        ] {
            let primary = primary_item(&meta).expect("认得出主条目");
            assert_eq!(primary.alpha_extent, None, "{meta:?}");
            // 主图自己的尺寸不受影响
            assert_eq!(primary.extent, Some((320, 240)));
        }
        // 没有 alpha 的文件（前面的夹具）也是 None
        assert_eq!(
            primary_item(&heic_file(&[1], 0)).unwrap().alpha_extent,
            None
        );
    }

    #[test]
    fn exif_orientation_mapping() {
        assert_eq!(exif_orientation(0), 1);
        assert_eq!(exif_orientation(1), 8);
        assert_eq!(exif_orientation(2), 3);
        assert_eq!(exif_orientation(3), 6);
        let none = PrimaryItem {
            extent: None,
            rotation_angle: None,
            alpha_extent: None,
        };
        assert_eq!(none.orientation(), 1);
        assert_eq!(
            PrimaryItem {
                rotation_angle: Some(3),
                ..none
            }
            .orientation(),
            6
        );
    }
}
