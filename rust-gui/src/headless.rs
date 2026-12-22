//! 无头壳测试：真引擎、无平台——经屏幕上的文字与选择器把壳的流程走一遍。
//!
//! 这里证明的是状态、结构、接线与文案（空态 → 选文件 → 建任务 → 收尾；失败；取消；设置落盘），
//! 以及指针做得出来的事：拖进窗口的文件、拖着排序。样式表也读得到（[`start_styled`]：底色、
//! 圆角、描边、光标、字号——DESIGN.md 的令牌落没落下去靠它守）。悬停与按下的底色、动画值、
//! 裁切观感、原生的拖放手势这些无头证不了，另在真窗口里核对。
//!
//! 要真引擎当被调方（`target/debug/zpack`，或环境变量 `ZPACK_BIN` 指路）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use nsh_core::file_dialog::{FileRequest, OpenDialog};
use nsh_core::geometry::{Bounds, Points, px};
use nsh_core::platform::{Idiom, Os};
use nsh_core::{AccessibilityRole, Checked, Color, Cursor, MountItem, NodeId, ViewStyle};
use nsh_engine::{EngineConfig, Environment};
use nsh_testing::{DragOptions, Headless, MemoryStorage, Screen};

use crate::engine::locate;
use crate::format::human_size;
use crate::tasks;

/// 主窗口的大小（与 [`crate::DEFAULT_SIZE`] 一致）
const VIEWPORT: (f32, f32) = crate::DEFAULT_SIZE;

/// 等一条任务跑完的上限
const TASK_TIMEOUT: Duration = Duration::from_secs(60);

/// 取消用例的大文件：够引擎压上几秒。随机字母压不小（ deflate 只能压到七成多），又压得慢
const CANCEL_BYTES: usize = 512 << 20;

/// 清单上方那个钮
const BROWSE_BUTTON: &str = "浏览选择…";

/// 引擎版本问到了时那一格的开头
const VERSION_ARRIVED: &str = "zpack version";

/// 任务卡上的「取消」钮（它没有单独的无障碍标签，名字就是钮上的字）
const CANCEL_BUTTON: &str = "role:button[取消]";

/// 解压台的主按钮（按角色精确点名：页面上还有「解压台」「取消解压」这些字样）
const EXTRACT_BUTTON: &str = "role:button[解压]";

/// 清单行 / 归档行行尾的移出徽章
const REMOVE_BADGE: &str = "label:移出清单";

/// 分卷夹具：压不小的一个文件，切成好几卷
const SPLIT_BYTES: usize = 200_000;

/// 生成密钥的主按钮——钮上的字与侧栏的页名同名，按无障碍名点名
const GENERATE_BUTTON: &str = "role:button[生成公钥私钥对]";

/// 加密 / 解密的主按钮（同上）
const ENCRYPT_BUTTON: &str = "role:button[加密明文或文件]";
const DECRYPT_BUTTON: &str = "role:button[解密密文或文件]";

/// Base64 页的输入框
const BASE64_INPUT: &str = "label:请输入要编码或解码的内容";

/// 一个用例一个草稿目录
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "zpack-gui-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建目录");
        Scratch(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// 造一个压不小的文件：伪随机字母铺满（压缩窗口只有 32KB，同一段每 4MiB 重复一次也找不着
    /// 可回引的长重复）；造得快
    fn noisy_file(&self, name: &str, bytes: usize) -> PathBuf {
        /// 重复的那一段有多长
        const SEGMENT: usize = 4 << 20;
        const ALPHABET: &[u8; 62] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut segment = Vec::with_capacity(SEGMENT.min(bytes));
        for _ in 0..SEGMENT.min(bytes) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            segment.push(ALPHABET[(state % 62) as usize]);
        }
        let path = self.path(name);
        let mut file = std::fs::File::create(&path).expect("建文件");
        let mut left = bytes;
        while left > 0 {
            let chunk = left.min(segment.len());
            std::io::Write::write_all(&mut file, &segment[..chunk]).expect("写文件");
            left -= chunk;
        }
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 无头用例一把锁。它们同在一个进程里：引擎登记表是全进程一张，而任何一套壳退出时都会请求
/// 取消「本应用」在跑的全部任务——两套壳并行，一套收场会把另一套正跑着的任务取消掉。真应用
/// 一个进程只有一套壳，碰不到这个；用例排队跑
static ONE_APP_AT_A_TIME: Mutex<()> = Mutex::new(());

/// 排在别的无头用例后面：拿到锁的这一套壳退出之前，别的用例不起壳（有用例半路 panic
/// 也不卡死后面的）
fn one_app_at_a_time() -> MutexGuard<'static, ()> {
    ONE_APP_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// 起一套桌面形态的壳：macOS、桌面习语、主窗口大小；存储给了就用它（落盘用例）
fn start(storage: Option<Arc<MemoryStorage>>) -> Headless {
    let environment = Environment {
        os: Os::MacOs,
        idiom: Idiom::Desktop,
        // 桌面平台替应用弹选择框；无头下没有平台，由用例代答
        file_requests: true,
        ..Environment::default()
    };
    Headless::start(EngineConfig {
        viewport: nsh_core::geometry::size(
            nsh_core::geometry::px(VIEWPORT.0),
            nsh_core::geometry::px(VIEWPORT.1),
        ),
        environment,
        storage: storage.map(|storage| storage as Arc<dyn nsh_core::storage::StorageBackend>),
        ..EngineConfig::new(crate::root())
    })
    .expect("起无头引擎")
}

/// 仓库构建出来的引擎在不在（不在就点名说要先构建，不静默跳过）
fn require_engine() {
    assert!(
        locate::locate().is_ok(),
        "先构建引擎（cargo build -p zpack）——这些用例拿它当被调方"
    );
}

/// 路径在屏幕上长什么样（清单条目与字段里都是完整路径）
fn shown(path: &Path) -> String {
    path.display().to_string()
}

/// 经「浏览选择…」把一批路径并进清单
fn browse(app: &mut Headless, paths: Vec<PathBuf>) -> Result<(), String> {
    app.wait_for(BROWSE_BUTTON)?;
    app.on_pick_paths(paths)?;
    app.press(BROWSE_BUTTON)
}

/// 段选里名字是 `name` 的那一项此刻是不是选中的
fn chosen(screen: &Screen, name: &str) -> bool {
    screen
        .selected(&format!("role:tab[{name}]"))
        .is_ok_and(|selected| selected)
}

/// 最近一次发出的选择框
fn last_open_dialog(screen: &Screen) -> Result<OpenDialog, String> {
    screen
        .file_requests()
        .iter()
        .rev()
        .find_map(|request| match request {
            FileRequest::OpenDialog(dialog) => Some(dialog.clone()),
            _ => None,
        })
        .ok_or_else(|| "没有发出选择框".to_owned())
}

/// 等到路径出现在盘上（或超时报错）
fn wait_for_file(app: &mut Headless, path: &Path, why: &str) -> Result<(), String> {
    app.wait_until(why, TASK_TIMEOUT, |_| path.exists())
}

/// 设置页上引擎版本那一格现在显示什么
fn version_shown(screen: &Screen) -> Option<String> {
    screen
        .texts()
        .into_iter()
        .find(|text| text.starts_with(VERSION_ARRIVED))
        .map(str::to_owned)
}

/// 用真引擎造夹具（压缩、加密、分卷）：在草稿目录里跑，返回它的 stdout
fn engine_run(scratch: &Scratch, args: &[&str]) -> String {
    let engine = locate::locate().expect("先构建引擎（cargo build -p zpack）");
    let output = std::process::Command::new(engine)
        .args(args)
        .current_dir(&scratch.0)
        .output()
        .expect("起引擎造夹具");
    assert!(
        output.status.success(),
        "造夹具没成（{}）：{}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("引擎的 stdout 是 UTF-8")
}

/// 本地文件的 `file:` 地址（拖放事件里系统给的就是这种）：保留字符之外一律百分号编码
/// 壳发给宿主的最后一份样式，按节点记
type Styles = Arc<Mutex<HashMap<NodeId, ViewStyle>>>;

/// 起一套壳并留下每个视图的样式表。读得到的是静态样式：底色、圆角、描边、光标；
/// 悬停 / 按下与动画值不进来（要看真窗口）
fn start_styled() -> (Headless, Styles) {
    let mut app = start(None);
    let styles: Styles = Arc::default();
    let seen = styles.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ViewStyle { id, style } = item {
                seen.lock().unwrap().insert(*id, (**style).clone());
            }
        }
    });
    (app, styles)
}

/// theme.json 里一个颜色令牌的浅色值（无头壳开在浅色下）
fn token(name: &str) -> Color {
    let (theme, _) =
        nsh_base::Theme::from_json_lenient(crate::THEME_JSON).expect("theme.json 能解析");
    Color::from(theme.color(name).expect("theme.json 有这个令牌").light)
}

/// 选择器点到的那一个视图
fn node_of(app: &Headless, selector: &str) -> Result<NodeId, String> {
    app.screen().id(selector)
}

/// 一个视图此刻的样子与位置（宽、高）
fn style_of(app: &Headless, styles: &Styles, node: NodeId) -> (ViewStyle, (f32, f32)) {
    let style = styles
        .lock()
        .unwrap()
        .get(&node)
        .cloned()
        .unwrap_or_else(|| panic!("视图 {node:?} 没有样式"));
    let size = app
        .screen()
        .layout_nodes()
        .iter()
        .find(|entry| entry.id == node)
        .map(|entry| (entry.bounds.size.width.0, entry.bounds.size.height.0))
        .unwrap_or_else(|| panic!("视图 {node:?} 不在版面上"));
    (style, size)
}

/// 一个视图此刻的宽与高
fn size_of_view(app: &Headless, node: NodeId) -> (f32, f32) {
    app.screen()
        .layout_nodes()
        .iter()
        .find(|entry| entry.id == node)
        .map(|entry| (entry.bounds.size.width.0, entry.bounds.size.height.0))
        .unwrap_or_else(|| panic!("视图 {node:?} 不在版面上"))
}

/// 一个视图外面那一层
fn parent_of(app: &Headless, node: NodeId) -> NodeId {
    app.screen()
        .layout_nodes()
        .iter()
        .find(|entry| entry.id == node)
        .expect("视图在版面上")
        .parent
}

/// 直接放在一个视图里面的那些
fn children_of(app: &Headless, node: NodeId) -> Vec<NodeId> {
    app.screen()
        .layout_nodes()
        .iter()
        .filter(|entry| entry.parent == node)
        .map(|entry| entry.id)
        .collect()
}

/// 屏上点得动的东西（按钮、段选项）：它的节点、无障碍名、能不能点
struct Clickable {
    node: NodeId,
    name: String,
    disabled: bool,
}

fn clickables(app: &Headless) -> Vec<Clickable> {
    let screen = app.screen();
    screen
        .layout_nodes()
        .iter()
        .filter_map(|entry| {
            let access = screen
                .accessibility(Some(&format!("view:{}", entry.id)))
                .ok()??;
            if !matches!(
                access.role,
                Some(
                    AccessibilityRole::Button
                        | AccessibilityRole::Tab
                        | AccessibilityRole::Checkbox
                        | AccessibilityRole::Switch
                        | AccessibilityRole::Combobox
                        | AccessibilityRole::Radio
                )
            ) {
                return None;
            }
            Some(Clickable {
                node: entry.id,
                name: access.label.unwrap_or(access.name),
                disabled: access.disabled,
            })
        })
        .collect()
}

/// 这一页上点得动、却不是手型光标的东西（按名字列出来；置灰的除外——点不动的东西不该伸手）
fn bare_hands(app: &Headless, styles: &Styles) -> Vec<String> {
    let mut bare: Vec<String> = Vec::new();
    for clickable in clickables(app) {
        let (style, _) = style_of(app, styles, clickable.node);
        if !clickable.disabled && style.cursor != Cursor::Pointer {
            bare.push(clickable.name);
        }
    }
    bare
}

fn file_uri(path: &Path) -> String {
    url::Url::from_file_path(path)
        .expect("测试路径必须是绝对本地路径")
        .into()
}

/// 打开时落在压缩台：清单空着，是空态邀请
#[test]
fn opens_on_the_compress_page_with_an_empty_invitation() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    let mut app = start(None);
    app.wait_for("拖入文件或文件夹")?;
    assert!(app.shows("支持多选，默认保存在文件旁，同名自动加序号"));
    assert!(app.shows(BROWSE_BUTTON));
    Ok(())
}

/// 浏览选中的文件与文件夹进清单：条目是完整路径，文件体积当场落定、空文件夹深查之后报「文件夹」；
/// 引导行报项数，默认包名跟着首输入走；同一个再选一次不重复
#[test]
fn browsing_adds_files_to_the_list_and_names_the_archive() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    let scratch = Scratch::new();
    let first = scratch.path("报告.txt");
    std::fs::write(&first, "hello").expect("写文件");
    let folder = scratch.path("资料");
    std::fs::create_dir(&folder).expect("建目录");

    let mut app = start(None);
    browse(&mut app, vec![first.clone(), folder.clone()])?;
    app.wait_for(&shown(&first))?;
    app.wait_for(&shown(&folder))?;
    app.wait_for("5B")?;
    app.wait_for("文件夹")?;
    app.wait_for("text:/已准备的压缩归档 2 项共 5B/")?;
    app.wait_for("text:报告（默认）")?;
    // 默认保存在首输入旁：完整目录写在字段下面
    app.wait_for(&format!("默认：{}", scratch.0.display()))?;

    // 同一个文件再选一次不重复
    browse(&mut app, vec![first])?;
    app.wait_for("text:/已准备的压缩归档 2 项共 5B/")?;
    assert_eq!(app.screen().count(REMOVE_BADGE)?, 2);
    Ok(())
}

/// 选文件框要的是文件与文件夹、可多选；选保存位置框只要文件夹、单个。选了目录就填进保存位置，
/// 「默认」那一行说明退场
#[test]
fn the_two_pickers_ask_for_different_things() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    let scratch = Scratch::new();
    let elsewhere = scratch.path("别处");
    std::fs::create_dir(&elsewhere).expect("建目录");

    let mut app = start(None);
    browse(&mut app, vec![scratch.path("a.txt")])?;
    app.wait_for("text:a（默认）")?;
    let browse_dialog = last_open_dialog(app.screen())?;
    assert!(
        browse_dialog.picks_files() && browse_dialog.picks_folders(),
        "选文件框要文件与文件夹都能选：{browse_dialog:?}"
    );
    assert!(
        browse_dialog.multiple,
        "选文件框要能多选：{browse_dialog:?}"
    );
    assert_eq!(browse_dialog.title.as_deref(), Some("选择要压缩的文件"));

    app.on_pick_paths(vec![elsewhere.clone()])?;
    app.press("label:选择保存位置")?;
    app.wait_for(&shown(&elsewhere))?;
    let folder_dialog = last_open_dialog(app.screen())?;
    assert!(
        folder_dialog.picks_folders() && !folder_dialog.picks_files(),
        "选保存位置框只要文件夹：{folder_dialog:?}"
    );
    assert!(
        !folder_dialog.multiple,
        "选保存位置只选一个：{folder_dialog:?}"
    );
    assert_eq!(folder_dialog.title.as_deref(), Some("选择保存位置"));
    let caption = format!("默认：{}", scratch.0.display());
    assert!(
        !app.shows(&caption),
        "填了保存位置就不该再说默认：{caption}"
    );
    Ok(())
}

/// 点「创建压缩包」：切到处理台，卡片做完给摘要，归档落在文件旁。派发之后压缩台立刻卸了——
/// 任务不跟页面走，照样跑到头
#[test]
fn creating_an_archive_runs_a_task_that_ends_done() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let first = scratch.path("报告.txt");
    std::fs::write(&first, "hello zpack").expect("写文件");
    let archive = scratch.path("报告.zip");

    let mut app = start(None);
    browse(&mut app, vec![first])?;
    app.wait_for("text:报告（默认）")?;
    app.press("创建压缩包")?;
    app.wait_for("报告.zip")?;
    // 摘要是「N 个文件 · 归档体积」（体积随引擎版本走，只认形状）
    app.wait_for_within("text:/1 个文件 · \\d+B/", TASK_TIMEOUT)?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert!(archive.is_file(), "归档要落在文件旁");
    Ok(())
}

/// 引擎报错：卡片写上原因，不留文件。压缩中途输入没了（被挪走或删掉）就是这样
#[test]
fn a_failing_engine_ends_the_card_with_its_reason() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let first = scratch.path("报告.txt");
    std::fs::write(&first, "hello").expect("写文件");
    let archive = scratch.path("报告.zip");

    let mut app = start(None);
    browse(&mut app, vec![first.clone()])?;
    app.wait_for("text:报告（默认）")?;
    std::fs::remove_file(&first).expect("删文件");
    app.press("创建压缩包")?;
    app.wait_for("报告.zip")?;
    app.wait_for_within(&format!("路径不存在：{}", first.display()), TASK_TIMEOUT)?;
    assert!(!archive.exists(), "失败不留归档");
    Ok(())
}

/// 取消：卡片转取消态，引擎停手，盘上写了一半的归档被清掉
#[test]
fn cancelling_removes_the_half_written_archive() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let big = scratch.noisy_file("影片素材.bin", CANCEL_BYTES);
    let archive = scratch.path("影片素材.zip");

    let mut app = start(None);
    browse(&mut app, vec![big])?;
    app.wait_for("text:影片素材（默认）")?;
    app.press("创建压缩包")?;
    app.wait_for("影片素材.zip")?;
    // 半成品已经在盘上才取消：证的是「清掉」，不是「还没来得及建」
    wait_for_file(&mut app, &archive, "引擎还没建出归档")?;
    app.press(CANCEL_BUTTON)
        .map_err(|reason| format!("取消没赶上（引擎已经做完了？）：{reason}"))?;
    app.wait_for("已取消")?;
    assert!(tasks::wait_for_engine_idle(TASK_TIMEOUT), "引擎没有退出");
    // 引擎自己删半成品；壳在引擎退出后补的那一刀落在阻塞线程上，再给它一点时间
    app.wait_until("半成品被清掉", TASK_TIMEOUT, |_| !archive.exists())?;
    Ok(())
}

/// 自定义分卷：空着要填、太小低于下限——红字在下面、主按钮禁用；填对了恢复
#[test]
fn an_invalid_custom_volume_disables_the_button() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    let scratch = Scratch::new();
    let mut app = start(None);
    browse(&mut app, vec![scratch.path("a.txt")])?;
    app.wait_for("text:a（默认）")?;
    app.press("label:高级设置")?;
    app.wait_for("压缩级别")?;
    app.press("label:分卷压缩")?;
    app.press("自定义")?;
    app.wait_for("体积必填，如 100MB、2GB、65536")?;
    assert!(
        !app.screen().enabled("创建压缩包")?,
        "空着不能派发：界面说自定义、引擎会当作不分卷"
    );

    app.type_text("label:自定义分卷体积", "10KB")?;
    app.wait_for("不能小于 64KB（分卷下限）")?;
    assert!(!app.screen().enabled("创建压缩包")?);

    app.clear("label:自定义分卷体积")?;
    app.type_text("label:自定义分卷体积", "300MB")?;
    app.wait_for("按填写的体积切为多卷（.001、.002…）")?;
    assert!(app.screen().enabled("创建压缩包")?);
    Ok(())
}

/// 换页：处理台的空态与设置页的几行，再回来清单还在
#[test]
fn navigation_switches_pages() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    let scratch = Scratch::new();
    let first = scratch.path("还在.txt");
    std::fs::write(&first, "x").expect("写文件");
    let mut app = start(None);
    app.wait_for(BROWSE_BUTTON)?;
    browse(&mut app, vec![first.clone()])?;
    app.wait_for(&shown(&first))?;

    app.press("处理台")?;
    app.wait_for("还没有任务")?;
    app.press("设置")?;
    app.wait_for("引擎版本")?;
    app.wait_for("深浅色来源")?;
    app.press("压缩台")?;
    app.wait_for(&shown(&first))?;
    Ok(())
}

/// 设置落盘：选了深色，存储里记着；用它再起一套，还是深色
#[test]
fn the_appearance_choice_is_stored() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    let storage = Arc::new(MemoryStorage::new([]));
    let mut app = start(Some(Arc::clone(&storage)));
    app.wait_for(BROWSE_BUTTON)?;
    app.press("设置")?;
    app.wait_for("跟随系统")?;
    app.press("深色")?;
    app.wait_until("深色被选中", TASK_TIMEOUT, |screen| {
        chosen(screen, "深色")
    })?;
    drop(app);
    let saved = storage
        .entries()
        .get("settings")
        .cloned()
        .unwrap_or_default();
    assert!(saved.contains("\"dark\""), "存储里要记着深色：{saved}");

    let mut app = start(Some(Arc::clone(&storage)));
    app.wait_for(BROWSE_BUTTON)?;
    app.press("设置")?;
    app.wait_until("重开还是深色", TASK_TIMEOUT, |screen| {
        chosen(screen, "深色")
    })?;
    Ok(())
}

/// 引擎版本：设置页一闪而过（版本还没问到就换页），问版本的那一段不跟页面走，回来照样有
#[test]
fn the_engine_version_arrives_even_after_leaving_the_page() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let mut app = start(None);
    app.wait_for(BROWSE_BUTTON)?;
    app.press("设置")?;
    app.wait_for("引擎版本")?;
    app.press("压缩台")?;
    app.wait_for("拖入文件或文件夹")?;
    app.press("设置")?;
    app.wait_for("引擎版本")?;
    app.wait_until("引擎版本到了", TASK_TIMEOUT, |screen| {
        version_shown(screen).is_some()
    })?;
    Ok(())
}
/// 读一个文本文件的内容；读不到是 None
fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// 清单可以拖着排序：把第一行拖过第二行，顺序换过来，默认包名跟着新的首输入走
#[test]
fn rows_can_be_dragged_into_a_new_order() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    let scratch = Scratch::new();
    let first = scratch.path("a.txt");
    let second = scratch.path("b.txt");
    std::fs::write(&first, "x").expect("写文件");
    std::fs::write(&second, "y").expect("写文件");

    let mut app = start(None);
    browse(&mut app, vec![first.clone(), second.clone()])?;
    app.wait_for(&shown(&first))?;
    app.wait_for("text:a（默认）")?;
    // 从第一行的中间竖着拖过第二行：落到它下面
    app.drag(
        &shown(&first),
        nsh_core::geometry::Point {
            x: px(0.0),
            y: px(60.0),
        },
        DragOptions::default(),
    )?;
    app.wait_for("text:b（默认）")?;
    Ok(())
}

/// 解压台：空态邀请 → 选定归档 → 引擎体检出格式、文件数与解压后的体积；默认解到归档旁；
/// 选压缩包的框只要文件、只选一个；移出徽章点得动（徽章靠悬停浮现——动画值不进无头的样式表，
/// 浮现本身在真窗口里核对）
#[test]
fn the_extract_page_probes_the_archive_you_pick() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    std::fs::write(scratch.path("a.txt"), "hello").expect("写文件");
    std::fs::write(scratch.path("b.txt"), "hellohello").expect("写文件");
    let archive = scratch.path("资料.zip");
    engine_run(
        &scratch,
        &["compress", "a.txt", "b.txt", "--output", "资料.zip"],
    );

    let mut app = start(None);
    app.first_render()?;
    app.press("解压台")?;
    app.wait_for("拖入压缩包开始解压")?;
    assert!(app.shows("自动识别格式与分卷：ZIP · 7Z · RAR · TAR 系 · ISO · CAB · WIM"));

    browse(&mut app, vec![archive.clone()])?;
    app.wait_for("已选定归档 资料.zip，可拖入替换，或")?;
    app.wait_for(&shown(&archive))?;
    app.wait_for("ZIP · 2 个文件 · 解压后 15B")?;
    app.wait_for("仅加密归档需要")?;
    app.wait_for(&format!("默认：{}", scratch.0.display()))?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_files() && !dialog.picks_folders(),
        "选压缩包的框只要文件：{dialog:?}"
    );
    assert!(!dialog.multiple, "一次只解一档：{dialog:?}");
    assert_eq!(dialog.title.as_deref(), Some("选择压缩包"));

    // 移出：回到空态邀请
    app.press(REMOVE_BADGE)?;
    app.wait_for("拖入压缩包开始解压")?;
    Ok(())
}

/// 解压：不留位置 = 引擎的智能解压，散装包在归档旁包一层；卡片给摘要。盘上的文件改过后原样
/// 再解一次：已存在的都跳过、不动它，卡片如实说
#[test]
fn extracting_unwraps_a_loose_archive_beside_itself_and_reports_skips() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    std::fs::write(scratch.path("one.txt"), "one").expect("写文件");
    std::fs::write(scratch.path("two.txt"), "two").expect("写文件");
    let archive = scratch.path("loose.zip");
    engine_run(
        &scratch,
        &["compress", "one.txt", "two.txt", "--output", "loose.zip"],
    );
    let unpacked = scratch.path("loose");

    let mut app = start(None);
    app.first_render()?;
    app.press("解压台")?;
    browse(&mut app, vec![archive.clone()])?;
    app.wait_for("ZIP · 2 个文件 · 解压后 6B")?;
    app.press(EXTRACT_BUTTON)?;
    app.wait_for("loose.zip")?;
    app.wait_for_within(r"text:/2 个文件 · 6B/", TASK_TIMEOUT)?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert_eq!(read(&unpacked.join("one.txt")).as_deref(), Some("one"));
    assert_eq!(read(&unpacked.join("two.txt")).as_deref(), Some("two"));

    // 盘上的文件改过了：再解一次不覆盖它，卡片如实报跳过
    std::fs::write(unpacked.join("one.txt"), "changed").expect("改文件");
    app.press("解压台")?;
    app.press(EXTRACT_BUTTON)?;
    app.wait_for_within(r"text:/没有新文件（已存在的 2 项已跳过）/", TASK_TIMEOUT)?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert_eq!(read(&unpacked.join("one.txt")).as_deref(), Some("changed"));
    Ok(())
}

/// 加密归档：体检报「已加密」，密码行的提示跟着变；填了解压位置就解进那个目录，密码对了才解得开。
/// 换一档归档时密码与解压位置都重置——上一档的密码不留给下一档
#[test]
fn an_encrypted_archive_opens_with_its_password_into_the_chosen_folder() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    std::fs::write(scratch.path("secret.txt"), "top secret").expect("写文件");
    let locked = scratch.path("secret.zip");
    engine_run(
        &scratch,
        &[
            "compress",
            "secret.txt",
            "--output",
            "secret.zip",
            "--password",
            "pw",
        ],
    );
    std::fs::write(scratch.path("open.txt"), "hello").expect("写文件");
    let plain = scratch.path("open.zip");
    engine_run(&scratch, &["compress", "open.txt", "--output", "open.zip"]);
    let elsewhere = scratch.path("别处");
    std::fs::create_dir(&elsewhere).expect("建目录");

    let mut app = start(None);
    app.first_render()?;
    app.press("解压台")?;
    browse(&mut app, vec![locked.clone()])?;
    app.wait_for("ZIP · 1 个文件 · 解压后 10B · 已加密")?;
    app.wait_for("归档已加密")?;

    // 选一个解压位置：只要文件夹、只选一个
    app.on_pick_paths(vec![elsewhere.clone()])?;
    app.press("label:选择解压位置")?;
    app.wait_for(&shown(&elsewhere))?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_folders() && !dialog.picks_files(),
        "选解压位置的框只要文件夹：{dialog:?}"
    );
    assert!(!dialog.multiple, "解压位置只选一个：{dialog:?}");
    assert_eq!(dialog.title.as_deref(), Some("选择解压位置"));

    app.type_text("label:解压密码", "pw")?;
    app.press(EXTRACT_BUTTON)?;
    app.wait_for("secret.zip")?;
    app.wait_for_within(r"text:/1 个文件 · 10B/", TASK_TIMEOUT)?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert_eq!(
        read(&elsewhere.join("secret.txt")).as_deref(),
        Some("top secret")
    );

    // 换一档：密码与解压位置都回到空
    app.press("解压台")?;
    browse(&mut app, vec![plain.clone()])?;
    app.wait_for("ZIP · 1 个文件 · 解压后 5B")?;
    app.wait_for("仅加密归档需要")?;
    assert_eq!(app.screen().input_text("label:解压密码")?, Some(""));
    assert!(!app.shows(&shown(&elsewhere)), "解压位置要跟着归档重置");
    app.wait_for(&format!("默认：{}", scratch.0.display()))?;
    Ok(())
}

/// 分卷集：选中的是第一卷，归档行行尾与体检行都报「共 N 卷」；解压时引擎自己续卷
#[test]
fn a_split_archive_reports_how_many_volumes_it_has() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    scratch.noisy_file("big.bin", SPLIT_BYTES);
    engine_run(
        &scratch,
        &[
            "compress",
            "big.bin",
            "--output",
            "vol.zip",
            "--volume-size",
            "64KB",
        ],
    );
    let volumes = std::fs::read_dir(&scratch.0)
        .expect("读目录")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("vol.zip."))
        .count();
    assert!(volumes > 1, "夹具要切成多卷：{volumes}");
    let first = scratch.path("vol.zip.001");
    let size = crate::format::human_size(SPLIT_BYTES as u64);

    let mut app = start(None);
    app.first_render()?;
    app.press("解压台")?;
    browse(&mut app, vec![first.clone()])?;
    app.wait_for(&format!("共 {volumes} 卷"))?;
    app.wait_for(&format!("ZIP · 1 个文件 · 解压后 {size} · 共 {volumes} 卷"))?;
    app.press(EXTRACT_BUTTON)?;
    app.wait_for("vol.zip.001")?;
    app.wait_for_within(&format!(r"text:/1 个文件 · {size}/"), TASK_TIMEOUT)?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert_eq!(
        std::fs::metadata(scratch.path("big.bin"))
            .map(|metadata| metadata.len())
            .ok(),
        Some(SPLIT_BYTES as u64),
        "续卷解出的文件要完整"
    );
    Ok(())
}

/// 拖进窗口的文件按当前页交给它：压缩台并入清单，解压台取头一个不是文件夹的；设置页不接。
/// 解压台只收到文件夹时说一声、仍停在空态；不是归档的文件，引擎的判语写在体检行
#[test]
fn files_dropped_on_the_window_reach_the_current_page() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let text = scratch.path("a.txt");
    std::fs::write(&text, "plain text").expect("写文件");
    let archive = scratch.path("a.zip");
    engine_run(&scratch, &["compress", "a.txt", "--output", "a.zip"]);
    let folder = scratch.path("资料");
    std::fs::create_dir(&folder).expect("建目录");

    let mut app = start(None);
    app.first_render()?;
    app.drop_files(
        "拖入文件或文件夹",
        vec![file_uri(&archive), file_uri(&folder)],
    )?;
    app.wait_for(&shown(&archive))?;
    app.wait_for(&shown(&folder))?;

    // 解压台：一批里有文件夹也有归档，取归档
    app.press("解压台")?;
    app.drop_files(
        "拖入压缩包开始解压",
        vec![file_uri(&folder), file_uri(&archive)],
    )?;
    app.wait_for("ZIP · 1 个文件 · 解压后 10B")?;

    // 设置页不接文件：回到解压台，选定的还是那一档
    app.press("设置")?;
    app.drop_files("引擎版本", vec![file_uri(&folder)])?;
    app.press("解压台")?;
    app.wait_for(&shown(&archive))?;

    // 只有文件夹：不当归档
    app.press(REMOVE_BADGE)?;
    app.wait_for("拖入压缩包开始解压")?;
    app.drop_files("拖入压缩包开始解压", vec![file_uri(&folder)])?;
    app.wait_for("资料 是文件夹，不是压缩包")?;
    app.wait_for("拖入压缩包开始解压")?;

    // 不是归档的文件：引擎的判语写在体检行，仍可尝试解压
    app.drop_files("拖入压缩包开始解压", vec![file_uri(&text)])?;
    app.wait_for(r"text:/无法识别的归档格式: .*，仍可尝试解压/")?;
    app.wait_for("格式不支持：a.txt")?;
    Ok(())
}

/// 等剪贴板里写上的正是 `text`（点了复制之后）
fn copied(app: &mut Headless, text: &str) -> Result<(), String> {
    app.wait_until("剪贴板写上了", TASK_TIMEOUT, |screen| {
        screen.clipboard() == Some(text)
    })
}

/// 引擎信封里一个字符串字段的值（夹具用：拿引擎自己当参照）
fn json_field(json: &str, name: &str) -> Option<String> {
    let start = json.find(&format!("\"{name}\":\""))? + name.len() + 4;
    let rest = &json[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

/// 生成密钥：选好保存位置、起了名字 → 一张结果卡报两把钥匙；点文件名复制的是全路径；
/// 再生成一次当场红行拒绝——密钥文件已经在了，不跑引擎也不覆盖
#[test]
fn a_key_pair_is_written_where_you_put_it_and_never_overwritten() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let private = scratch.path("team_private.pem");
    let public = scratch.path("team_public.pem");

    let mut app = start(None);
    app.first_render()?;
    app.press("生成密钥")?;
    app.wait_for("生成 RSA 公钥私钥对")?;
    app.wait_for("keypair（默认）")?;
    app.wait_for("桌面")?;

    // 保存位置：只要文件夹、只选一个
    app.on_pick_paths(vec![scratch.0.clone()])?;
    app.press("label:选择保存位置")?;
    app.wait_for(&shown(&scratch.0))?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_folders() && !dialog.picks_files(),
        "选保存位置的框只要文件夹：{dialog:?}"
    );
    assert!(!dialog.multiple, "保存位置只选一个：{dialog:?}");
    assert_eq!(dialog.title.as_deref(), Some("选择保存位置"));

    app.type_text("label:名字", "team")?;
    app.press(GENERATE_BUTTON)?;
    app.wait_for_within("已生成 2048 位密钥对", TASK_TIMEOUT)?;
    assert!(private.is_file() && public.is_file(), "两把钥匙都要写出来");
    app.wait_for("team_public.pem")?;
    assert!(!app.shows(&shown(&private)), "卡上只写文件名，全路径靠点");

    // 点文件名 = 复制全路径；底行点目录 = 复制目录
    app.press("label:私钥")?;
    copied(&mut app, &shown(&private))?;
    app.press("label:保存位置")?;
    copied(&mut app, &shown(&scratch.0))?;

    // 再来一次：两把钥匙已经在，当场红行
    app.press(GENERATE_BUTTON)?;
    app.wait_for(&format!("密钥文件已存在: {}", shown(&private)))?;
    app.wait_for_gone("已生成 2048 位密钥对", TASK_TIMEOUT)?;
    Ok(())
}

/// 加密 / 解密（文本方式）：明文配公钥出密文，密文配私钥还原出明文；钥匙拿反了，引擎的话写在
/// 红字里
#[test]
fn text_is_encrypted_with_the_public_key_and_read_back_with_the_private_one() -> Result<(), String>
{
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    engine_run(
        &scratch,
        &["crypto", "genkey", "--bits", "2048", "--output", "kp"],
    );
    let public = scratch.path("kp_public.pem");
    let private = scratch.path("kp_private.pem");
    let secret = "top secret 消息";

    let mut app = start(None);
    app.first_render()?;
    app.press("加密")?;
    app.wait_for("公钥加密任意文件")?;
    app.type_text("label:明文", secret)?;
    // 没选钥匙：主按钮灰着
    assert!(!app.screen().enabled(ENCRYPT_BUTTON)?, "没有公钥不能加密");
    app.on_pick_paths(vec![public.clone()])?;
    app.press("label:选择公钥文件")?;
    app.wait_for(&shown(&public))?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_files() && !dialog.picks_folders(),
        "选公钥的框只要文件：{dialog:?}"
    );
    assert_eq!(dialog.title.as_deref(), Some("选择公钥文件"));
    app.press(ENCRYPT_BUTTON)?;
    app.wait_for("密文（Base64）")?;
    let ciphertext = app
        .screen()
        .input_text("label:密文（Base64）")?
        .ok_or("结果框里没有密文")?
        .to_owned();
    assert!(
        ciphertext.len() > 40 && !ciphertext.contains("secret"),
        "密文是一长串 Base64，不含明文：{ciphertext}"
    );
    app.press("复制")?;
    copied(&mut app, &ciphertext)?;

    // 解密页：粘贴密文、选私钥 → 明文
    app.press("解密")?;
    app.wait_for("私钥解密还原文件")?;
    app.type_text("label:密文", &ciphertext)?;
    app.on_pick_paths(vec![private.clone()])?;
    app.press("label:选择私钥文件")?;
    app.wait_for(&shown(&private))?;
    app.press(DECRYPT_BUTTON)?;
    app.wait_for("明文")?;
    assert_eq!(app.screen().input_text("label:明文")?, Some(secret));

    // 加密页上把私钥当公钥用：引擎说认不出，红字照搬
    app.press("加密")?;
    app.on_pick_paths(vec![private.clone()])?;
    app.press("label:选择公钥文件")?;
    app.wait_for(&shown(&private))?;
    app.press(ENCRYPT_BUTTON)?;
    app.wait_for_within("无法解析公钥: 无法解析公钥 DER 数据", TASK_TIMEOUT)?;
    assert!(!app.shows("密文（Base64）"), "出错时结果块换成错误行");
    Ok(())
}

/// 加密 / 解密（文件方式）：拖到哪个字段就填哪个，文件夹拖进文件字段说一声不填；输出填了个
/// 相对名字，落在输入文件旁；解密回去内容一字不差
#[test]
fn files_dropped_on_a_field_fill_that_field_and_the_output_lands_beside_the_input()
-> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    engine_run(
        &scratch,
        &["crypto", "genkey", "--bits", "2048", "--output", "kp"],
    );
    let public = scratch.path("kp_public.pem");
    let private = scratch.path("kp_private.pem");
    let input = scratch.path("机密 文档.txt");
    std::fs::write(&input, "hello zpack").expect("写文件");
    let folder = scratch.path("资料");
    std::fs::create_dir(&folder).expect("建目录");

    let mut app = start(None);
    app.first_render()?;
    app.press("加密")?;
    app.press("文件")?;
    app.wait_for("输入文件")?;
    app.wait_for("未选择")?;

    app.drop_files("label:选择输入文件", vec![file_uri(&input)])?;
    app.wait_for(&shown(&input))?;
    app.wait_for("11B")?;
    // 输出的占位跟着输入走：输入旁的 .enc
    app.wait_for(&format!("{}（默认）", shown(&input) + ".enc"))?;

    // 文件夹拖进公钥字段：说一声，不填
    app.drop_files("label:选择公钥文件", vec![file_uri(&folder)])?;
    app.wait_for("资料 是文件夹，不是文件")?;
    assert!(!app.shows(&shown(&folder)));
    assert!(!app.screen().enabled(ENCRYPT_BUTTON)?);
    app.drop_files("label:选择公钥文件", vec![file_uri(&public)])?;
    app.wait_for(&shown(&public))?;

    // 填一个相对的输出名：落在输入文件旁（不是壳的工作目录）
    app.type_text("label:输出文件", "cipher.enc")?;
    app.press(ENCRYPT_BUTTON)?;
    let output = scratch.path("cipher.enc");
    wait_for_file(&mut app, &output, "加密文件没写到输入旁")?;
    let written = std::fs::metadata(&output)
        .map(|meta| meta.len())
        .unwrap_or_default();
    app.wait_for_within(
        &format!(
            "{}  ·  {}",
            shown(&output),
            crate::format::human_size(written)
        ),
        TASK_TIMEOUT,
    )?;
    app.wait_for(crate::ui::parts::reveal_label())?;

    // 解密回去：缺省输出是剥掉 .enc 再接 .dec
    app.press("解密")?;
    app.press("文件")?;
    app.drop_files("label:选择密文文件", vec![file_uri(&output)])?;
    app.drop_files("label:选择私钥文件", vec![file_uri(&private)])?;
    app.wait_for(&format!("{}（默认）", shown(&scratch.path("cipher.dec"))))?;
    app.press(DECRYPT_BUTTON)?;
    let plain = scratch.path("cipher.dec");
    wait_for_file(&mut app, &plain, "解密文件没写到密文旁")?;
    assert_eq!(read(&plain).as_deref(), Some("hello zpack"));
    Ok(())
}

/// Base64：空着不能转；编码后输入即清空、结果进历史卡；点结果即复制；解码回来原文一字不差；
/// 新的在前；删得掉一条；不是 Base64 的输入，引擎的话写在红字里
#[test]
fn base64_converts_both_ways_and_keeps_a_history_you_can_copy_from() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let mut app = start(None);
    app.first_render()?;
    app.press("Base64")?;
    app.wait_for("文本 ⇄ Base64，点击历史卡片里的内容即可复制")?;
    app.wait_for("已输入 0")?;
    assert!(!app.screen().enabled("文本 → Base64")?, "空着不能转");

    app.type_text(BASE64_INPUT, "hello 中文")?;
    app.wait_for("已输入 8")?;
    app.press("文本 → Base64")?;
    app.wait_for_within("Encode", TASK_TIMEOUT)?;
    app.wait_for("原文 8 / 结果 16")?;
    // 跑完输入即清空，按钮又灰了
    app.wait_until("输入清空", TASK_TIMEOUT, |screen| {
        screen.input_text(BASE64_INPUT) == Ok(Some(""))
    })?;
    assert!(!app.screen().enabled("文本 → Base64")?);

    // 点结果即复制
    app.press("label:复制第 1 条的结果")?;
    app.wait_until("结果进了剪贴板", TASK_TIMEOUT, |screen| {
        screen
            .clipboard()
            .is_some_and(|text| text.chars().count() == 16)
    })?;
    let encoded = app.screen().clipboard().unwrap_or_default().to_owned();

    // 解码回来：新卡在前
    app.type_text(BASE64_INPUT, &encoded)?;
    app.press("Base64 → 文本")?;
    app.wait_for_within("Decode", TASK_TIMEOUT)?;
    app.wait_for_within("原文 16 / 结果 8", TASK_TIMEOUT)?;
    app.press("label:复制第 1 条的结果")?;
    copied(&mut app, "hello 中文")?;

    // 删掉旧的那条（第 2 条）
    app.press("label:删除第 2 条记录")?;
    app.wait_for_gone("Encode", TASK_TIMEOUT)?;
    assert_eq!(app.screen().count("label:删除第 1 条记录")?, 1);
    assert_eq!(app.screen().count("label:删除第 2 条记录")?, 0);

    // 不是 Base64 的输入
    app.type_text(BASE64_INPUT, "not base64!!")?;
    app.press("Base64 → 文本")?;
    app.wait_for_within("text:/无效的 Base64 输入/", TASK_TIMEOUT)?;
    assert_eq!(
        app.screen().input_text(BASE64_INPUT)?,
        Some("not base64!!"),
        "出错不清输入"
    );
    app.press("清除")?;
    app.wait_for("已输入 0")?;
    Ok(())
}

/// 文件哈希：文件夹拖进页面不入列（说一声）；两个文件各出一张卡；只算一个文件时才有期望值一栏，
/// 填错了红字并禁用主按钮，填对了给判定（匹配 / 不匹配）；移出清单回到空态
#[test]
fn hashes_are_listed_and_an_expected_value_gives_a_verdict() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let first = scratch.path("a.txt");
    std::fs::write(&first, "12345").expect("写文件");
    let second = scratch.path("b.txt");
    std::fs::write(&second, "67890").expect("写文件");
    let folder = scratch.path("资料");
    std::fs::create_dir(&folder).expect("建目录");
    let expected = json_field(
        &engine_run(&scratch, &["hash", "a.txt", "--algorithm", "md5"]),
        "hash",
    )
    .ok_or("引擎没报 a.txt 的哈希")?;
    const EMPTY_LEAD: &str = "已准备的待校验文件 0 项共 0B，可拖拽加入或";

    let mut app = start(None);
    app.first_render()?;
    app.press("文件哈希")?;
    app.wait_for(EMPTY_LEAD)?;
    assert!(!app.screen().enabled("计算哈希")?);

    // 文件夹拖进整页：不入列
    app.drop_files(EMPTY_LEAD, vec![file_uri(&folder)])?;
    app.wait_for("已忽略 1 个文件夹——哈希只对文件计算")?;
    app.wait_for(EMPTY_LEAD)?;

    // 文件进清单：重复的不加
    app.drop_files(
        EMPTY_LEAD,
        vec![file_uri(&first), file_uri(&second), file_uri(&first)],
    )?;
    app.wait_for(&shown(&first))?;
    app.wait_for(&shown(&second))?;
    app.wait_for("text:/已准备的待校验文件 2 项共 10B/")?;
    assert!(!app.shows("留空=只计算"), "两个文件时没有期望值一栏");
    let dialog_probe = last_open_dialog(app.screen());
    assert!(dialog_probe.is_err(), "拖进来的文件不弹选择框");

    // 选择框：文件、可多选
    app.press("浏览选择…")?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_files() && !dialog.picks_folders() && dialog.multiple,
        "选哈希文件的框要文件、能多选：{dialog:?}"
    );
    assert_eq!(dialog.title.as_deref(), Some("选择要计算哈希的文件"));
    app.on_pick_paths(vec![first.clone()])?;
    app.wait_for("text:/已准备的待校验文件 2 项共 10B/")?;

    // 换算法
    app.press("label:算法")?;
    app.press("MD5")?;
    app.press("计算哈希")?;
    app.wait_for_within(&expected, TASK_TIMEOUT)?;
    app.wait_for("MD5")?;

    // 清空
    app.press("清空")?;
    app.wait_for(EMPTY_LEAD)?;
    app.wait_for_gone(&expected, TASK_TIMEOUT)?;

    // 只算一个文件：期望值
    app.drop_files(EMPTY_LEAD, vec![file_uri(&first)])?;
    app.wait_for("留空=只计算")?;
    app.type_text("label:期望值", "zz")?;
    app.wait_for("期望值只能是十六进制字符（0-9、a-f）")?;
    assert!(!app.screen().enabled("计算哈希")?);
    app.clear("label:期望值")?;
    app.type_text("label:期望值", "abc")?;
    app.wait_for("MD5 的哈希是 32 位，现在是 3 位")?;
    assert!(!app.screen().enabled("计算哈希")?);
    app.clear("label:期望值")?;
    // 期望值大小写都认
    app.type_text("label:期望值", &expected.to_uppercase())?;
    app.press("计算哈希")?;
    app.wait_for("匹配")?;
    app.press("复制")?;
    copied(&mut app, &expected)?;

    // 盘上的文件改了：不匹配（判定类的结论为否，结果照常带回）
    std::fs::write(&first, "changed").expect("改文件");
    app.press("计算哈希")?;
    app.wait_for("不匹配")?;

    // 移出清单：回到空态
    app.press(REMOVE_BADGE)?;
    app.wait_for(EMPTY_LEAD)?;
    app.wait_for_gone("不匹配", TASK_TIMEOUT)?;
    Ok(())
}

/// 随机生成：密码的长度与字符集跟着选择走（勾选不关菜单、全不选不能生成、自定义分组只出那些
/// 符号）；UUID 跟着形态走
#[test]
fn passwords_follow_the_checked_character_sets_and_uuids_the_chosen_format() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let mut app = start(None);
    app.first_render()?;
    app.press("随机生成")?;
    app.wait_for("随机密码与 UUID，生成后点击复制")?;
    app.wait_for("小写·大写·数字·符号")?;

    // 缺省 16 位
    app.press("role:button[生成密码]")?;
    app.wait_for("复制")?;
    app.press("复制")?;
    app.wait_until("16 位的密码", TASK_TIMEOUT, |screen| {
        screen
            .clipboard()
            .is_some_and(|text| text.chars().count() == 16)
    })?;
    let previous = app.screen().clipboard().unwrap_or_default().to_owned();

    // 长度 8
    app.press("label:长度")?;
    app.press("8")?;
    app.press("role:button[生成密码]")?;
    app.wait_for_gone(&previous, TASK_TIMEOUT)?;
    app.wait_for("复制")?;
    app.press("复制")?;
    app.wait_until("8 位的密码", TASK_TIMEOUT, |screen| {
        screen
            .clipboard()
            .is_some_and(|text| text.chars().count() == 8)
    })?;
    let previous = app.screen().clipboard().unwrap_or_default().to_owned();

    // 勾掉大写与数字：菜单不关，摘要跟着变；生成的密码里没有大写字母和数字
    app.press("label:字符集")?;
    app.wait_for("小写字母")?;
    // 菜单项的无障碍名 = 标题 + 右侧的示例小字
    app.press("role:menuitemcheckbox[大写字母 A–Z]")?;
    app.wait_for("小写·数字·符号")?;
    app.press("role:menuitemcheckbox[数字 0–9]")?;
    app.wait_for("小写·符号")?;
    app.press_key("Escape")?;
    app.wait_for_gone("小写字母", TASK_TIMEOUT)?;
    app.press("role:button[生成密码]")?;
    app.wait_for_gone(&previous, TASK_TIMEOUT)?;
    app.wait_for("复制")?;
    app.press("复制")?;
    app.wait_until("只剩小写与符号的密码", TASK_TIMEOUT, |screen| {
        screen.clipboard().is_some_and(|text| {
            text.chars().count() == 8
                && !text.chars().any(|character| character.is_ascii_uppercase())
                && text.chars().any(|character| character.is_ascii_lowercase())
        })
    })?;
    let password = app.screen().clipboard().unwrap_or_default().to_owned();
    assert!(
        !password.chars().any(|character| character.is_ascii_digit()),
        "数字勾掉了就不该出现：{password}"
    );

    // 全不选：占位「未选择」，主按钮灰
    app.press("label:字符集")?;
    app.press("role:menuitemcheckbox[小写字母 a–z]")?;
    app.press("role:menuitemcheckbox[符号 !@#$%^&*…]")?;
    app.wait_for("未选择")?;
    app.press_key("Escape")?;
    app.wait_for_gone("小写字母", TASK_TIMEOUT)?;
    assert!(
        !app.screen().enabled("role:button[生成密码]")?,
        "一类都没勾不能生成密码"
    );

    // 「自定义」子菜单：只勾标点与括号，密码只由这些符号组成
    app.press("label:字符集")?;
    app.press("自定义")?;
    app.wait_for("标点")?;
    app.press("role:menuitemcheckbox[标点 .,:;!?]")?;
    app.press("role:menuitemcheckbox[括号 ()[]{}<>]")?;
    app.wait_for("2 组")?;
    app.press_key("Escape")?;
    app.wait_for_gone("标点", TASK_TIMEOUT)?;
    app.wait_for("自定义")?;
    app.press("role:button[生成密码]")?;
    app.wait_for_gone(&password, TASK_TIMEOUT)?;
    app.wait_for("复制")?;
    app.press("复制")?;
    app.wait_until("只有自定义符号的密码", TASK_TIMEOUT, |screen| {
        screen.clipboard().is_some_and(|text| {
            text.chars().count() == 8
                && text
                    .chars()
                    .all(|character| ".,:;!?()[]{}<>".contains(character))
        })
    })?;
    let previous = app.screen().clipboard().unwrap_or_default().to_owned();

    // UUID：标准的带四个连字符
    app.press("UUID")?;
    app.wait_for("大小写与连字符")?;
    app.press("role:button[生成 UUID]")?;
    app.wait_for_gone(&previous, TASK_TIMEOUT)?;
    app.wait_for("复制")?;
    app.press("复制")?;
    app.wait_until("标准 UUID", TASK_TIMEOUT, |screen| {
        screen.clipboard().is_some_and(|text| {
            text.len() == 36
                && text.matches('-').count() == 4
                && text
                    .chars()
                    .all(|character| character.is_ascii_hexdigit() || character == '-')
        })
    })?;
    let previous = app.screen().clipboard().unwrap_or_default().to_owned();

    // 大写无连字符
    app.press("label:格式")?;
    app.press("大写无连字符")?;
    app.press("role:button[生成 UUID]")?;
    app.wait_for_gone(&previous, TASK_TIMEOUT)?;
    app.wait_for("复制")?;
    app.press("复制")?;
    app.wait_until("大写无连字符的 UUID", TASK_TIMEOUT, |screen| {
        screen.clipboard().is_some_and(|text| {
            text.len() == 32
                && !text.contains('-')
                // 十六进制的大写写法：字母大写，数字照旧
                && text
                    .chars()
                    .all(|character| character.is_ascii_hexdigit() && !character.is_ascii_lowercase())
        })
    })?;
    Ok(())
}

// ── 文档家族：PDF 合并 / 提取页 / 旋转 / 页面尺寸 / Office 转换 ──

/// 两个矩形有没有叠在一起
fn overlaps(first: Bounds<Points>, second: Bounds<Points>) -> bool {
    let apart = first.origin.x.0 + first.size.width.0 <= second.origin.x.0
        || second.origin.x.0 + second.size.width.0 <= first.origin.x.0
        || first.origin.y.0 + first.size.height.0 <= second.origin.y.0
        || second.origin.y.0 + second.size.height.0 <= first.origin.y.0;
    !apart
}

/// 人读体积在屏上的形状（848B、1.2KB、3MB）
const SHOWN_SIZE: &str = r"\d+(\.\d+)?[KM]?B";

/// 文档五页在侧栏上的名字
const MERGE_PAGE: &str = "PDF 合并";
const EXTRACT_PAGE: &str = "PDF 提取页";
const OFFICE_PAGE: &str = "Office 转换";
const ROTATE_PAGE: &str = "PDF 旋转";
const RESIZE_PAGE: &str = "页面尺寸";

/// 四页的主按钮（按名字精确点名：页面上还有同义的别的字样）
const MERGE_BUTTON: &str = "role:button[合并 PDF]";
const PDF_EXTRACT_BUTTON: &str = "role:button[提取页面]";
const CONVERT_BUTTON: &str = "role:button[转换文档]";
const ROTATE_BUTTON: &str = "role:button[旋转页面]";
const RESIZE_BUTTON: &str = "role:button[统一尺寸]";

/// Office 引擎清单里的勾选框（名字就是引擎的叫法）
const BUILTIN_BOX: &str = "role:checkbox[内置引擎]";
const LIBREOFFICE_BOX: &str = "role:checkbox[LibreOffice]";

/// 勾选清单卡下的那句提示
const ENGINES_HINT: &str = "勾上要用的，行尾的数字是使用的先后；前面的转不动自动换下一个";

/// 造一个 PDF（夹具用）：`labels` 每项一页，页上一行字。内容流不压缩——产物的页序、取了哪几页
/// 就按这些字在文件里的先后核。手拼的形状拿 pymupdf 核过（页数、页上的字都对）
fn write_pdf(path: &Path, labels: &[&str]) {
    /// 每页的宽与高（点）
    const PAGE_WIDTH: u32 = 200;
    const PAGE_HEIGHT: u32 = 300;

    let mut objects: Vec<Vec<u8>> = vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()];
    let kids: Vec<String> = (0..labels.len())
        .map(|idx| format!("{} 0 R", 4 + 2 * idx))
        .collect();
    objects.push(
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            labels.len()
        )
        .into_bytes(),
    );
    objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    for (idx, label) in labels.iter().enumerate() {
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_WIDTH} {PAGE_HEIGHT}] /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>",
                5 + 2 * idx
            )
            .into_bytes(),
        );
        let stream = format!("BT /F1 18 Tf 40 250 Td ({label}) Tj ET");
        objects.push(
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            )
            .into_bytes(),
        );
    }
    let mut out: Vec<u8> = b"%PDF-1.4\n".to_vec();
    let mut offsets: Vec<usize> = Vec::new();
    for (number, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", number + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    std::fs::write(path, out).expect("写 PDF 夹具");
}

/// 一个勾选框此刻勾没勾
fn checked(app: &Headless, selector: &str) -> Result<bool, String> {
    Ok(app.screen().accessibility_state(selector)?.checked == Some(Checked::True))
}

/// 字节串里从左到右依次找得到这几段（产物的页序靠它核）
fn appears_in_order(haystack: &[u8], needles: &[&[u8]]) -> bool {
    let mut rest = haystack;
    for needle in needles {
        let Some(position) = rest
            .windows(needle.len())
            .position(|window| window == *needle)
        else {
            return false;
        };
        rest = &rest[position + needle.len()..];
    }
    true
}

/// 本机的 LibreOffice 引擎能不能用（能用才跑那条「勾它来转」的支线——装没装因机器而异）
fn libreoffice_usable(scratch: &Scratch) -> bool {
    let detected: serde_json::Value =
        serde_json::from_str(&engine_run(scratch, &["office", "detect"])).expect("探测结果是 JSON");
    detected["data"]["engines"]
        .as_array()
        .is_some_and(|engines| {
            engines.iter().any(|engine| {
                engine["engine"] == "libreoffice"
                    && engine["installs"].as_array().is_some_and(|installs| {
                        installs.iter().any(|install| install["usable"] == true)
                    })
            })
        })
}

/// 文件多大
fn bytes_of(path: &Path) -> u64 {
    std::fs::metadata(path).expect("量文件").len()
}

/// 合并 PDF：清单收认得出是 PDF 的（别的族跳过并说一声）；一个还合不了，两个才行；产物名字自己起，
/// 落在首文件旁；页序照清单
#[test]
fn pdfs_merge_in_the_order_of_the_list() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let first = scratch.path("甲.pdf");
    let second = scratch.path("乙.pdf");
    let note = scratch.path("笔记.txt");
    write_pdf(&first, &["alpha page"]);
    write_pdf(&second, &["bravo one", "bravo two"]);
    std::fs::write(&note, "plain text").expect("写文件");
    let merged = scratch.path("合集.pdf");
    const EMPTY_LEAD: &str = "已准备的PDF 0 项共 0B，可拖拽加入，按清单顺序合并";

    let mut app = start(None);
    app.first_render()?;
    app.press(MERGE_PAGE)?;
    app.wait_for(EMPTY_LEAD)?;
    assert!(!app.screen().enabled(MERGE_BUTTON)?, "一个都合不了");

    // 拖进整页：纯文本认得出不是 PDF，跳过并说一声；PDF 进清单——但只有一个，还是合不了
    app.drop_files(EMPTY_LEAD, vec![file_uri(&note), file_uri(&first)])?;
    app.wait_for("已跳过 1 个非PDF文件")?;
    app.wait_for(&format!(
        "已准备的PDF 1 项共 {}，可拖拽加入，按清单顺序合并",
        human_size(bytes_of(&first))
    ))?;
    app.wait_for(&shown(&first))?;
    assert!(!app.shows(&shown(&note)), "不是 PDF 的不入清单");
    assert!(!app.screen().enabled(MERGE_BUTTON)?, "两个及以上才合得了");

    // 「浏览选择…」再加一个：选择框要文件、能多选
    app.on_pick_paths(vec![second.clone()])?;
    app.press(BROWSE_BUTTON)?;
    app.wait_for(&shown(&second))?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_files() && !dialog.picks_folders() && dialog.multiple,
        "选合并文件的框要 PDF 文件、能多选：{dialog:?}"
    );
    assert_eq!(dialog.title.as_deref(), Some("选择要合并的 PDF"));
    app.wait_for(&format!(
        "已准备的PDF 2 项共 {}，可拖拽加入，按清单顺序合并",
        human_size(bytes_of(&first) + bytes_of(&second))
    ))?;
    assert!(app.screen().enabled(MERGE_BUTTON)?);
    // 输出位置缺省是首文件旁
    app.wait_for(&format!("默认：{}", scratch.0.display()))?;

    // 产物名字自己起；空着是「合并文档」
    app.wait_for("合并文档（默认）")?;
    app.type_text("label:名字", "合集")?;
    app.press(MERGE_BUTTON)?;
    app.wait_for("PDF 合并")?;
    app.wait_for_within(&format!(r"text:/^合集\.pdf · {SHOWN_SIZE}$/"), TASK_TIMEOUT)?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert!(merged.is_file(), "产物落在首文件旁");
    let written = std::fs::read(&merged).expect("读产物");
    assert!(
        appears_in_order(&written, &[b"alpha page", b"bravo one", b"bravo two"]),
        "页序照清单：甲的三页在前、乙的两页在后"
    );
    let info = engine_run(&scratch, &["pdf", "info", "合集.pdf"]);
    assert!(info.contains("\"page_count\":3"), "{info}");

    // 回到页面：清单还在（换页不清状态）
    app.press(MERGE_PAGE)?;
    app.wait_for(&shown(&second))?;
    // 取消：回到空态
    app.press("取消")?;
    app.wait_for(EMPTY_LEAD)?;
    Ok(())
}

/// 提取页：一次只处理一个文件（拖进来一批取头一个并说一声）；页码必填、填错红字禁用；产物是源旁的
/// `<基名>-extract.pdf`，只有点到的那几页
#[test]
fn pages_are_extracted_by_the_range_you_type() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let source = scratch.path("资料.pdf");
    write_pdf(&source, &["alpha page", "bravo page", "charlie page"]);
    let other = scratch.path("另一份.pdf");
    write_pdf(&other, &["other page"]);
    let product = scratch.path("资料-extract.pdf");

    let mut app = start(None);
    app.first_render()?;
    app.press(EXTRACT_PAGE)?;
    app.wait_for("拖入PDF，或")?;
    app.wait_for("未选择")?;
    assert!(!app.screen().enabled(PDF_EXTRACT_BUTTON)?, "没选文件不能派");

    // 一批里取头一个
    app.drop_files("拖入PDF，或", vec![file_uri(&source), file_uri(&other)])?;
    app.wait_for("这一页一次处理一个文件，已取第一个")?;
    app.wait_for(&shown(&source))?;
    assert!(!app.shows(&shown(&other)));
    app.wait_for(&format!(
        "已准备的PDF 1 项共 {}，可拖拽替换，或",
        human_size(bytes_of(&source))
    ))?;
    app.wait_for(&format!("默认：{}", scratch.0.display()))?;
    // 页码必填：空着不能派
    assert!(!app.screen().enabled(PDF_EXTRACT_BUTTON)?);
    // 选择框：只要文件、只选一个
    app.press("label:选择 PDF")?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_files() && !dialog.picks_folders() && !dialog.multiple,
        "选 PDF 的框只要一个文件：{dialog:?}"
    );
    assert_eq!(dialog.title.as_deref(), Some("选择 PDF"));

    // 填错：红字在下面、主按钮灰
    app.type_text("label:页码区间", "5-2")?;
    app.wait_for("页码区间「5-2」起点大于终点")?;
    assert!(!app.screen().enabled(PDF_EXTRACT_BUTTON)?);
    app.clear("label:页码区间")?;
    app.type_text("label:页码区间", "1,3")?;
    app.wait_for_gone("页码区间「5-2」起点大于终点", TASK_TIMEOUT)?;
    app.press(PDF_EXTRACT_BUTTON)?;
    app.wait_for("资料.pdf")?;
    app.wait_for_within(
        &format!(r"text:/^资料-extract\.pdf · {SHOWN_SIZE}$/"),
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    let written = std::fs::read(&product).expect("读产物");
    assert!(contains(&written, b"alpha page") && contains(&written, b"charlie page"));
    assert!(!contains(&written, b"bravo page"), "没点的页不在产物里");
    Ok(())
}

/// 字节串里有没有这一段
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// 旋转：方向下拉定引擎的子命令，页码留空是全部页；只改元数据（右转 90° 每页都是 90）
#[test]
fn pages_rotate_by_the_chosen_direction() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let source = scratch.path("资料.pdf");
    write_pdf(&source, &["alpha page", "bravo page"]);
    let product = scratch.path("资料-rotated.pdf");

    let mut app = start(None);
    app.first_render()?;
    app.press(ROTATE_PAGE)?;
    app.drop_files("拖入PDF，或", vec![file_uri(&source)])?;
    app.wait_for(&shown(&source))?;
    // 页码可留空；方向缺省左转，换成右转
    assert!(app.screen().enabled(ROTATE_BUTTON)?);
    app.press("label:方向")?;
    app.press("右转 90°")?;
    app.wait_for("右转 90°")?;
    app.press(ROTATE_BUTTON)?;
    app.wait_for("资料.pdf")?;
    app.wait_for_within(
        &format!(r"text:/^资料-rotated\.pdf · {SHOWN_SIZE}$/"),
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert!(product.is_file());
    let info = engine_run(&scratch, &["pdf", "info", "资料-rotated.pdf"]);
    assert!(info.contains("\"rotation\":90"), "{info}");
    assert!(
        info.contains("\"page_count\":2"),
        "页码留空是全部页：{info}"
    );

    // 页码填了就只转那几页：填错照样红字禁用
    app.press(ROTATE_PAGE)?;
    app.type_text("label:页码", "x")?;
    app.wait_for("页码「x」要用正整数")?;
    assert!(!app.screen().enabled(ROTATE_BUTTON)?);
    Ok(())
}

/// 页面尺寸：含文字页引擎缺省拒绝——卡片写原因、不留文件；勾了「含文字页仍缩放」才转；自定义尺寸
/// 填错红字禁用
#[test]
fn pages_resize_once_text_pages_are_allowed() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let source = scratch.path("资料.pdf");
    write_pdf(&source, &["alpha page", "bravo page"]);
    let product = scratch.path("资料-resized.pdf");

    let mut app = start(None);
    app.first_render()?;
    app.press(RESIZE_PAGE)?;
    app.drop_files("拖入PDF，或", vec![file_uri(&source)])?;
    app.wait_for(&shown(&source))?;
    // 纸型缺省 A4
    app.press("label:纸型")?;
    app.wait_for("A4 横向")?;
    app.press_key("Escape")?;
    app.wait_for_gone("A4 横向", TASK_TIMEOUT)?;

    // 不放行：引擎说这几页含文字，卡片如实写
    app.press(RESIZE_BUTTON)?;
    app.wait_for("资料.pdf")?;
    app.wait_for_within(r"text:/选中页中第 1、2 页含文字/", TASK_TIMEOUT)?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert!(!product.exists(), "被拒绝时不留产物");

    // 回到页面，源文件还在；放行 + 自定义尺寸
    app.press(RESIZE_PAGE)?;
    app.wait_for(&shown(&source))?;
    app.press("label:含文字页仍缩放")?;
    app.press("label:纸型")?;
    app.press("自定义…")?;
    app.type_text("label:宽（毫米）", "0")?;
    app.wait_for("宽要大于 0（毫米）")?;
    assert!(!app.screen().enabled(RESIZE_BUTTON)?);
    app.clear("label:宽（毫米）")?;
    app.type_text("label:宽（毫米）", "100")?;
    app.type_text("label:高（毫米）", "150")?;
    app.wait_for_gone("宽要大于 0（毫米）", TASK_TIMEOUT)?;
    app.press(RESIZE_BUTTON)?;
    app.wait_for("资料.pdf")?;
    app.wait_for_within(
        &format!(r"text:/^资料-resized\.pdf · {SHOWN_SIZE}$/"),
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    let info = engine_run(&scratch, &["pdf", "info", "资料-resized.pdf"]);
    assert!(info.contains("\"width_mm\":100"), "{info}");
    assert!(info.contains("\"height_mm\":150"), "{info}");
    Ok(())
}

/// Office 转换：进页面即探测本机装了什么，内置引擎缺省勾着；目标格式跟着源文件走；勾光了主按钮灰；
/// 旧格式转出新格式。装了 LibreOffice 的机器再走一条支线：只勾它，摘要说是谁转的
#[test]
fn office_documents_convert_with_the_checked_engines() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    // 仓库里的合成夹具（机器造的，不含任何人的文档）：拷一份出来，产物落在草稿目录
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("rust-cli/tests/fixtures/office/legacy.doc");
    assert!(fixture.is_file(), "合成夹具不在：{}", fixture.display());
    let source = scratch.path("旧文档.doc");
    std::fs::copy(&fixture, &source).expect("拷夹具");
    let product = scratch.path("旧文档.docx");

    let mut app = start(None);
    app.first_render()?;
    app.press(OFFICE_PAGE)?;
    app.wait_for("转换引擎")?;
    app.wait_for(BUILTIN_BOX)?;
    assert!(checked(&app, BUILTIN_BOX)?, "缺省勾内置引擎");
    app.wait_for(ENGINES_HINT)?;
    app.wait_for("拖入文档，或")?;
    assert!(!app.screen().enabled(CONVERT_BUTTON)?);

    // 目标格式跟着扩展名走；输出位置缺省源文件旁
    app.drop_files("拖入文档，或", vec![file_uri(&source)])?;
    app.wait_for(&shown(&source))?;
    app.wait_for("DOC → DOCX")?;
    app.wait_for(&format!(
        "已准备的文档 1 项共 {}，可拖拽替换，或",
        human_size(bytes_of(&source))
    ))?;
    app.wait_for(&format!("默认：{}", scratch.0.display()))?;
    assert!(app.screen().enabled(CONVERT_BUTTON)?);
    // 选择框：只要文件、只选一个
    app.press("label:选择要转换的文档")?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_files() && !dialog.picks_folders() && !dialog.multiple,
        "选文档的框只要一个文件：{dialog:?}"
    );

    // 勾光了：提示点名要做什么，主按钮灰；勾回来恢复
    app.press(BUILTIN_BOX)?;
    app.wait_for("至少勾一个转换引擎")?;
    assert!(!app.screen().enabled(CONVERT_BUTTON)?);
    app.press(BUILTIN_BOX)?;
    app.wait_for(ENGINES_HINT)?;
    assert!(app.screen().enabled(CONVERT_BUTTON)?);

    // 只勾内置 = 不带引擎参数：内置引擎转出 DOCX
    app.press(CONVERT_BUTTON)?;
    app.wait_for("旧文档.doc")?;
    app.wait_for_within(
        &format!(r"text:/^旧文档\.docx · {SHOWN_SIZE}$/"),
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert!(product.is_file());
    let listing = engine_run(&scratch, &["list", "旧文档.docx"]);
    assert!(listing.contains("word/document.xml"), "{listing}");

    // 装了 LibreOffice 的机器：只勾它——参数带上它，摘要说是它转的
    if libreoffice_usable(&scratch) {
        app.press(OFFICE_PAGE)?;
        app.wait_for("DOC → DOCX")?;
        app.press(BUILTIN_BOX)?;
        app.press(LIBREOFFICE_BOX)?;
        app.press(CONVERT_BUTTON)?;
        app.wait_for("旧文档.doc")?;
        app.wait_for_within(
            &format!(r"text:/^旧文档 2\.docx · {SHOWN_SIZE} · LibreOffice$/"),
            TASK_TIMEOUT,
        )?;
        app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
        assert!(scratch.path("旧文档 2.docx").is_file());
    }
    Ok(())
}

/// 提示不挡钮：浮层停在顶边正中（标题栏之下），只盖到引导句的文字——组件库缺省停在右下角，
/// 正好压在主按钮上；换到右上角又压着引导行行尾的「浏览选择…」。提示在的时候两个钮都点得到
#[test]
fn a_toast_never_covers_the_primary_button() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let first = scratch.path("甲.pdf");
    let second = scratch.path("乙.pdf");
    let note = scratch.path("笔记.txt");
    write_pdf(&first, &["alpha page"]);
    write_pdf(&second, &["bravo page"]);
    std::fs::write(&note, "plain text").expect("写文件");

    let mut app = start(None);
    app.first_render()?;
    app.press(MERGE_PAGE)?;
    app.drop_files(
        "已准备的PDF 0 项共 0B，可拖拽加入，按清单顺序合并",
        vec![file_uri(&first), file_uri(&second), file_uri(&note)],
    )?;
    app.wait_for("已跳过 1 个非PDF文件")?;
    assert!(app.screen().enabled(MERGE_BUTTON)?);

    // 版面：提示与「浏览选择…」、主按钮都不相交
    let toast = app
        .screen()
        .layout("text:已跳过 1 个非PDF文件")?
        .ok_or("提示不在版面上")?
        .bounds;
    for selector in [BROWSE_BUTTON, MERGE_BUTTON] {
        let button = app.screen().layout(selector)?.ok_or("钮不在版面上")?.bounds;
        assert!(
            !overlaps(toast, button),
            "{selector}({button:?}) 被提示({toast:?})压住了"
        );
    }
    // 提示还在的时候：两个钮都点得到
    assert!(app.shows("已跳过 1 个非PDF文件"));
    app.press(BROWSE_BUTTON)?;
    app.press_key("Escape")?;
    assert!(app.shows("已跳过 1 个非PDF文件"));
    app.press(MERGE_BUTTON)?;
    app.wait_for("PDF 合并")?;
    Ok(())
}

/// 工具页的件带着设计的令牌：段选是浅灰轨道 + 选中的品牌蓝胶囊（轨道 28 高圆角 8、项 24 高）、
/// 文件字段 32 高白底描边圆角 8、主按钮 44 高品牌蓝、字符集触发器占满控位封顶 232、
/// 面板 180 宽；引导句 13 号灰字
#[test]
fn tool_widgets_carry_the_design_colors_and_sizes() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    let (mut app, styles) = start_styled();
    app.first_render()?;
    app.press("生成密钥")?;
    app.wait_for("生成 RSA 公钥私钥对")?;

    // 段选：轨道、选中的那一格由跟在后面的指示块着色（项自己是透明的）
    let (track, track_size) = style_of(&app, &styles, node_of(&app, "role:tablist[密钥长度]")?);
    assert_eq!(track.background_color, token("zpack-surface-hover"));
    assert_eq!(track.border_radius.0, 8.0);
    assert_eq!(track_size.1, 28.0, "轨道 28 高（2 的内边距 + 24 的项）");
    let (chosen, chosen_size) = style_of(&app, &styles, node_of(&app, "role:tab[2048]")?);
    assert_eq!(chosen_size, (47.0, 24.0));
    assert_eq!(
        chosen.background_color.0 & 0xff,
        0,
        "项自己透明，蓝色在它后面的指示块上"
    );
    let pills: Vec<NodeId> = children_of(&app, node_of(&app, "role:tablist[密钥长度]")?)
        .into_iter()
        .filter(|node| style_of(&app, &styles, *node).0.background_color == token("primary"))
        .collect();
    assert_eq!(pills.len(), 1, "轨道里着品牌蓝的只有选中的那一块");
    let (pill, pill_size) = style_of(&app, &styles, pills[0]);
    assert_eq!(pill_size, chosen_size, "指示块与选中的项一样大");
    assert_eq!(pill.border_radius.0, 6.0);

    // 文件字段：选择钮外面那一层就是字段框
    let field_node = parent_of(&app, node_of(&app, "label:选择保存位置")?);
    let (field, field_size) = style_of(&app, &styles, field_node);
    assert_eq!(field.background_color, token("zpack-surface"));
    assert_eq!(field.border_radius.0, 8.0);
    assert_eq!(field.borders.widths.top.0, 1.0);
    assert!(field_size.1 >= 32.0, "字段 32 高：{field_size:?}");

    // 主按钮
    let (cta, cta_size) = style_of(&app, &styles, node_of(&app, GENERATE_BUTTON)?);
    assert_eq!(cta.background_color, token("primary"));
    assert_eq!(cta.border_radius.0, 8.0);
    assert_eq!(cta_size.1, 44.0);

    // 引导句
    let lead = app.screen().span_style("text:生成 RSA 公钥私钥对")?;
    assert_eq!(lead.font_size.0, 13.0);
    assert_eq!(lead.color, token("muted-foreground"));

    // 设置页的外观段选是同一套
    app.press("设置")?;
    app.wait_for("外观")?;
    let (track, _) = style_of(&app, &styles, node_of(&app, "role:tablist[外观]")?);
    assert_eq!(track.background_color, token("zpack-surface-hover"));
    assert_eq!(track.border_radius.0, 8.0);

    // 随机生成：触发器封顶 232、32 高白底描边；面板 180 宽
    app.press("随机生成")?;
    app.wait_for("小写·大写·数字·符号")?;
    let (trigger, trigger_size) = style_of(&app, &styles, node_of(&app, "label:字符集")?);
    assert_eq!(trigger_size, (232.0, 32.0));
    assert_eq!(trigger.background_color, token("zpack-surface"));
    assert_eq!(trigger.border_radius.0, 8.0);
    assert_eq!(trigger.borders.widths.top.0, 1.0);
    app.press("label:字符集")?;
    app.wait_for("小写字母")?;
    let (menu, menu_size) = style_of(&app, &styles, node_of(&app, "role:menu")?);
    assert_eq!(menu_size.0, 180.0);
    assert_eq!(menu.background_color, token("zpack-surface"));
    assert_eq!(menu.border_radius.0, 8.0);
    Ok(())
}

/// 凡可点必带手型：工具页六页、刻录页、归档浏览、视频音频四页、图片三页、文档五页与设置页上
/// 每个按钮、段选项、勾选框、开关、下拉、单选项都是手型光标（置灰的除外——点不动的东西不该伸手）
#[test]
fn every_clickable_thing_on_the_tool_pages_shows_a_hand() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    std::fs::write(scratch.path("a.txt"), "hello").expect("写文件");
    engine_run(&scratch, &["compress", "a.txt", "--output", "a.zip"]);
    engine_run(&scratch, &["image", "new", "a.png", "10x10"]);
    sample_video(&scratch);
    let (mut app, styles) = start_styled();
    app.first_render()?;
    for page in [
        "压缩台",
        "解压台",
        "归档浏览",
        "刻录光盘",
        "视频转换",
        "视频压缩",
        "音频转换",
        "音频压缩",
        "生成密钥",
        "加密",
        "解密",
        "Base64",
        "文件哈希",
        "随机生成",
        "图片转换",
        "图片压缩",
        "新建图片",
        "PDF 合并",
        "PDF 提取页",
        "Office 转换",
        "PDF 旋转",
        "页面尺寸",
        "设置",
    ] {
        app.press(page)?;
        // 压缩台与解压台空着时只有邀请：给了输入，完整的表单才出来
        if page == "压缩台" {
            browse(&mut app, vec![scratch.path("a.txt")])?;
            app.press("label:高级设置")?;
            app.wait_for("压缩级别")?;
        } else if page == "解压台" {
            browse(&mut app, vec![scratch.path("a.zip")])?;
            app.wait_for("ZIP · 1 个文件 · 解压后 5B")?;
        } else if page == "归档浏览" {
            // 校验钮、密码行的眼睛钮、行动行的两个钮要给了归档才出来
            browse(&mut app, vec![scratch.path("a.zip")])?;
            app.wait_for_within(ARCHIVE_PROBE, TASK_TIMEOUT)?;
        } else if page == "刻录光盘" {
            // 引导行行尾的「清空」要有清单才出（刻录机下拉与擦空开关要有刻录机才出——
            // 那两样在假引擎的用例里审计）
            std::fs::create_dir_all(scratch.path("文件夹")).expect("建目录");
            browse(
                &mut app,
                vec![scratch.path("文件夹"), scratch.path("a.txt")],
            )?;
            app.wait_for_within(BURN_LIST_LEAD, TASK_TIMEOUT)?;
        } else if page == "Office 转换" {
            // 勾选框要等探测回来才有
            app.wait_for("role:checkbox[内置引擎]")?;
        } else if page == "视频转换"
            || page == "视频压缩"
            || page == "音频转换"
            || page == "音频压缩"
        {
            // 文件字段尾部的「显示」钮要给了输入才出来
            let clip = scratch.path("片头.mp4");
            browse(&mut app, vec![clip.clone()])?;
            app.wait_for(&shown(&clip))?;
        } else if page == "图片转换" || page == "图片压缩" {
            // 预览画框、清单与「清空」要给了输入才出来
            browse(&mut app, vec![scratch.path("a.png")])?;
            app.wait_for("10 × 10 px")?;
        }
        let bare: Vec<String> = bare_hands(&app, &styles)
            .into_iter()
            .map(|name| format!("{page}：{name}"))
            .collect();
        assert!(bare.is_empty(), "这些点得动的东西不是手型：{bare:?}");
    }
    Ok(())
}

/// 文档页的件带着设计的令牌：下拉 32 高白底描边圆角 8；页码输入框同款；开关开了之后轨道是品牌蓝；
/// Office 的引擎清单卡是白底描边圆角 10
#[test]
fn document_widgets_carry_the_design_colors_and_sizes() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let (mut app, styles) = start_styled();
    app.first_render()?;

    // 方向下拉
    app.press(ROTATE_PAGE)?;
    let (trigger, trigger_size) = style_of(&app, &styles, node_of(&app, "label:方向")?);
    assert_eq!(trigger_size.1, 32.0, "{trigger_size:?}");
    assert_eq!(trigger.background_color, token("zpack-surface"));
    assert_eq!(trigger.border_radius.0, 8.0);
    assert_eq!(trigger.borders.widths.top.0, 1.0);

    // 纸型下拉同款；「含文字页仍缩放」没开时没有品牌蓝，开了轨道着品牌蓝
    app.press(RESIZE_PAGE)?;
    let (trigger, trigger_size) = style_of(&app, &styles, node_of(&app, "label:纸型")?);
    assert_eq!(trigger_size.1, 32.0, "{trigger_size:?}");
    assert_eq!(trigger.background_color, token("zpack-surface"));
    assert_eq!(trigger.borders.widths.top.0, 1.0);
    // 开关底下的后代里着品牌蓝的个数（`wait_until` 的谓词只拿得到屏幕，就按屏幕找）
    let brand_blue_under = |screen: &Screen| -> usize {
        let mut stack = vec![screen.id("label:含文字页仍缩放").expect("开关在屏上")];
        let mut found = 0;
        while let Some(node) = stack.pop() {
            for entry in screen
                .layout_nodes()
                .iter()
                .filter(|entry| entry.parent == node)
            {
                let branded = styles
                    .lock()
                    .unwrap()
                    .get(&entry.id)
                    .is_some_and(|style| style.background_color == token("primary"));
                found += usize::from(branded);
                stack.push(entry.id);
            }
        }
        found
    };
    assert_eq!(brand_blue_under(app.screen()), 0, "没开时轨道不该是品牌蓝");
    app.press("label:含文字页仍缩放")?;
    app.wait_until("开关开了", TASK_TIMEOUT, |screen| {
        brand_blue_under(screen) > 0
    })?;

    // 页码输入框
    app.press(EXTRACT_PAGE)?;
    let (field, field_size) = style_of(&app, &styles, node_of(&app, "label:页码区间")?);
    assert_eq!(field_size.1, 32.0, "{field_size:?}");
    assert_eq!(field.background_color, token("zpack-surface"));
    assert_eq!(field.border_radius.0, 8.0);
    assert_eq!(field.borders.widths.top.0, 1.0);

    // 引擎清单卡：标题所在行的外面那一层
    app.press(OFFICE_PAGE)?;
    app.wait_for(BUILTIN_BOX)?;
    let card_node = parent_of(&app, parent_of(&app, node_of(&app, "text:转换引擎")?));
    let (card, _) = style_of(&app, &styles, card_node);
    assert_eq!(card.background_color, token("zpack-surface"));
    assert_eq!(card.border_radius.0, 10.0);
    assert_eq!(card.borders.widths.top.0, 1.0);
    Ok(())
}

/// 路径一律完整显示：拖进一个路径很长的文件，字段里换行铺开、字段跟着长高——不截断、不被裁掉；
/// 路径 13 号正文色，体积 12 号等宽灰字
#[test]
fn a_long_path_wraps_inside_the_field_instead_of_being_cut() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    let scratch = Scratch::new();
    let mut deep = scratch.path("一个名字很长很长的目录-abcdefghijklmnopqrstuvwxyz-0123456789");
    for _ in 0..3 {
        deep = deep.join("再来一层名字很长很长的目录-abcdefghijklmnopqrstuvwxyz");
    }
    std::fs::create_dir_all(&deep).map_err(|error| error.to_string())?;
    let file = deep.join("文件.txt");
    std::fs::write(&file, "x").map_err(|error| error.to_string())?;
    let shown_path = shown(&file);

    let mut app = start(None);
    app.first_render()?;
    app.press("加密")?;
    app.press("文件")?;
    app.drop_files("label:选择输入文件", vec![file_uri(&file)])?;
    app.wait_for(&shown_path)?;
    let path_layout = app
        .screen()
        .layout(&shown_path)?
        .ok_or("屏上没有这段路径")?;
    assert!(
        !path_layout.clipped,
        "路径被裁掉了：{:?}",
        path_layout.bounds
    );
    assert!(
        path_layout.bounds.size.height.0 > 40.0,
        "长路径该折成好几行：{:?}",
        path_layout.bounds
    );
    let field = parent_of(&app, node_of(&app, "label:选择输入文件")?);
    let field_size = size_of_view(&app, field);
    assert!(field_size.1 > 60.0, "字段框该跟着长高：{field_size:?}");

    let path_style = app.screen().span_style(&shown_path)?;
    assert_eq!(path_style.font_size.0, 13.0);
    assert_eq!(path_style.color, token("foreground"));
    app.wait_for("1B")?;
    let size_style = app.screen().span_style("text:1B")?;
    assert_eq!(size_style.font_size.0, 12.0);
    assert_eq!(size_style.color, token("muted-foreground"));
    Ok(())
}

// ── 图片家族 ──

/// 侧栏上的三页与三颗主按钮
const IMAGE_CONVERT_PAGE: &str = "图片转换";
const IMAGE_COMPRESS_PAGE: &str = "图片压缩";
const IMAGE_NEW_PAGE: &str = "新建图片";
const IMAGE_CONVERT_BUTTON: &str = "role:button[转换]";
const IMAGE_COMPRESS_BUTTON: &str = "role:button[压缩图片]";
const IMAGE_NEW_BUTTON: &str = "role:button[生成图片]";

/// 预览画框读图中时框里的话（无头环境不加载图片，这句话就是稳态）
const FRAME_LOADING: &str = "读取中…";

/// 压缩页的两句提醒
const SOME_SKIPPED: &str =
    "其中 1 张不是 JPG，目标体积对它们不生效，已跳过——要压请先在「图片转换」转成 .jpg";
const NONE_IS_JPEG: &str =
    "所选的都不是 JPG——目标体积压缩只压得了 JPG；其余格式请先在「图片转换」转成 .jpg";

/// 压缩页「先缩尺寸」与「只降画质」的说明
const SIZE_FIRST_NOTE: &str =
    "画质钉在 q90（视觉无损档），逐档缩小分辨率；缩到 5% 仍装不下才降画质兜底";
const QUALITY_ONLY_NOTE: &str = "分辨率绝不缩小，清晰度一路降到 q1；仍装不下就失败";

/// 等到这颗钮灰下去（主按钮的可用态跟着信号走，按下之后要等一拍才落）
fn wait_disabled(app: &mut Headless, selector: &'static str, why: &str) -> Result<(), String> {
    app.wait_until(why, TASK_TIMEOUT, |screen| {
        screen.enabled(selector) == Ok(false)
    })
}

/// 等到这颗钮亮回来
fn wait_enabled(app: &mut Headless, selector: &'static str, why: &str) -> Result<(), String> {
    app.wait_until(why, TASK_TIMEOUT, |screen| {
        screen.enabled(selector) == Ok(true)
    })
}

/// BMP 的文件头与信息头各多少字节
const BMP_FILE_HEADER: usize = 14;
const BMP_INFO_HEADER: usize = 40;

/// 手写一张全是噪点的 BMP（24 位、不压缩、自下而上存行）。拿去让引擎转成 JPEG——噪点压不小，
/// 够当「压到目标体积」的源图（空白图一压就没了，试不出缩没缩）
fn write_noisy_bmp(path: &Path, width: usize, height: usize) {
    let row_bytes = (width * 3 + 3) & !3;
    let image_bytes = row_bytes * height;
    let data_offset = (BMP_FILE_HEADER + BMP_INFO_HEADER) as u32;
    let mut bytes = Vec::with_capacity(data_offset as usize + image_bytes);
    bytes.extend_from_slice(b"BM");
    bytes.extend_from_slice(&(data_offset + image_bytes as u32).to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&data_offset.to_le_bytes());
    bytes.extend_from_slice(&(BMP_INFO_HEADER as u32).to_le_bytes());
    bytes.extend_from_slice(&(width as i32).to_le_bytes());
    bytes.extend_from_slice(&(height as i32).to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&24u16.to_le_bytes());
    bytes.extend_from_slice(&[0; 24]);
    assert_eq!(bytes.len(), data_offset as usize, "BMP 的头正好 54 字节");
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    for _ in 0..image_bytes {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        bytes.push(state as u8);
    }
    std::fs::write(path, bytes).expect("写 BMP 夹具");
}

/// 图片转换：别的族拖不进来；拖进一张图，输入文件上方出预览画框，左列提示是问引擎来的像素
/// 尺寸；输出格式选 WebP，产物落在源旁、格式与尺寸都对。图片加载失败时「读取中…」让位
#[test]
fn an_image_converts_to_the_format_you_pick() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let source = scratch.path("照片.png");
    engine_run(
        &scratch,
        &["image", "new", "照片.png", "400x300", "--color", "red"],
    );
    let product = scratch.path("照片.webp");
    let note = scratch.path("笔记.txt");
    std::fs::write(&note, "plain text").expect("写文件");
    const EMPTY_LEAD: &str = "拖入图片，或";

    let mut app = start(None);
    app.first_render()?;
    app.press(IMAGE_CONVERT_PAGE)?;
    app.wait_for(EMPTY_LEAD)?;
    app.wait_for("未选择")?;
    assert!(
        !app.screen().enabled(IMAGE_CONVERT_BUTTON)?,
        "没选文件不能派"
    );
    assert!(!app.shows(FRAME_LOADING), "没选文件时没有画框");

    // 纯文本认得出不是图片：拒收并说一声
    app.drop_files(EMPTY_LEAD, vec![file_uri(&note)])?;
    app.wait_for("格式不支持：笔记.txt")?;
    app.drop_files(EMPTY_LEAD, vec![file_uri(&source)])?;
    app.wait_for(&format!(
        "已准备的图片 1 项共 {}，可拖拽替换，或",
        human_size(bytes_of(&source))
    ))?;
    app.wait_for(&shown(&source))?;
    app.wait_for(FRAME_LOADING)?;
    app.wait_for("400 × 300 px")?;
    app.wait_for(&format!("默认：{}", scratch.0.display()))?;
    // 画框自己是一个钮：点一下在 Finder 中显示
    let frame = node_of(&app, "label:在 Finder 中显示：照片.png")?;
    assert!(
        app.screen().enabled(&format!("view:{frame}"))?,
        "画框点得动"
    );
    assert!(app.screen().enabled(IMAGE_CONVERT_BUTTON)?);

    // 输出格式：缺省 PNG，六种里选 WebP
    app.press("label:输出格式")?;
    app.wait_for("WebP")?;
    app.press("WebP")?;
    app.press(IMAGE_CONVERT_BUTTON)?;
    app.wait_for("照片.png")?;
    app.wait_for_within(
        &format!(r"text:/^照片\.webp · {SHOWN_SIZE}$/"),
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert!(product.is_file(), "产物落在源文件旁");
    let info = engine_run(&scratch, &["image", "info", "照片.webp"]);
    assert!(
        info.contains("\"format\":\"webp\"")
            && info.contains("\"width\":400")
            && info.contains("\"height\":300"),
        "{info}"
    );

    // 回到页面：源文件还在，画框照旧读图中；图片加载失败时「读取中…」让位
    app.press(IMAGE_CONVERT_PAGE)?;
    app.wait_for(FRAME_LOADING)?;
    app.fail_images(&shown(&source))?;
    app.wait_for_gone(FRAME_LOADING, TASK_TIMEOUT)?;
    // 取消：回到空态
    app.press("取消")?;
    app.wait_for(EMPTY_LEAD)?;
    app.wait_for("未选择")?;
    app.wait_for_gone(FRAME_LOADING, TASK_TIMEOUT)?;
    assert!(!app.shows("400 × 300 px"), "清掉源文件，尺寸提示也走");
    Ok(())
}

/// 图片压缩：只压得了 JPG。一张时出预览画框与输入文件字段，策略的说明跟着选中项走；再拖一张
/// PNG 进来变成清单，提醒条点名哪张不压；派出去的只有 JPG，产物压到目标以内、摘要说原体积与
/// 缩到百分之几；自定义体积填错红字禁用；一张 JPG 都没有时主按钮灰
#[test]
fn images_are_compressed_to_the_target_and_only_jpegs_get_tasks() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let noisy = scratch.path("噪点.bmp");
    write_noisy_bmp(&noisy, 800, 600);
    engine_run(&scratch, &["image", "convert", "噪点.bmp", "照片.jpg"]);
    let photo = scratch.path("照片.jpg");
    let drawing = scratch.path("线稿.png");
    engine_run(
        &scratch,
        &["image", "new", "线稿.png", "300x200", "--color", "blue"],
    );
    let product = scratch.path("照片-compressed.jpg");
    /// 压到的目标体积
    const TARGET_BYTES: u64 = 100 * 1024;
    assert!(
        bytes_of(&photo) > TARGET_BYTES,
        "夹具要比目标大才压得动：{}",
        bytes_of(&photo)
    );
    const EMPTY_LEAD: &str = "拖入要压缩的图片，或";
    const BAD_TARGET: &str = "体积要大于 0，如 100MB、2GB、65536";

    let mut app = start(None);
    app.first_render()?;
    app.press(IMAGE_COMPRESS_PAGE)?;
    app.wait_for(EMPTY_LEAD)?;
    assert!(!app.screen().enabled(IMAGE_COMPRESS_BUTTON)?);

    // 一张 JPG：预览画框 + 输入文件字段；说明跟着策略走
    app.drop_files(EMPTY_LEAD, vec![file_uri(&photo)])?;
    app.wait_for(&format!(
        "已准备的图片 1 项共 {}，可拖拽加入或",
        human_size(bytes_of(&photo))
    ))?;
    app.wait_for(&shown(&photo))?;
    app.wait_for(FRAME_LOADING)?;
    app.wait_for("800 × 600 px")?;
    app.wait_for(SIZE_FIRST_NOTE)?;
    app.press("只降画质")?;
    app.wait_for(QUALITY_ONLY_NOTE)?;
    assert!(!app.shows(SIZE_FIRST_NOTE), "说明只留选中那一项的");
    app.press("先缩尺寸")?;
    app.wait_for(SIZE_FIRST_NOTE)?;
    app.wait_for_gone(QUALITY_ONLY_NOTE, TASK_TIMEOUT)?;
    // 选压缩文件的框要图片文件、能多选
    app.press("label:选择要压缩的图片")?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_files() && !dialog.picks_folders() && dialog.multiple,
        "选压缩图片的框要文件、能多选：{dialog:?}"
    );

    // 再拖一张 PNG：变成清单，画框让位；提醒条点名一张不压，主按钮还点得动
    app.drop_files("目标体积", vec![file_uri(&drawing)])?;
    app.wait_for(&format!(
        "已准备的图片 2 项共 {}，可拖拽加入或",
        human_size(bytes_of(&photo) + bytes_of(&drawing))
    ))?;
    app.wait_for(&shown(&drawing))?;
    app.wait_for_gone(FRAME_LOADING, TASK_TIMEOUT)?;
    app.wait_for(SOME_SKIPPED)?;
    assert!(app.screen().enabled(IMAGE_COMPRESS_BUTTON)?, "还有一张 JPG");

    // 自定义体积：空着不能派，填错红字
    app.press("label:目标体积")?;
    app.press("自定义…")?;
    wait_disabled(&mut app, IMAGE_COMPRESS_BUTTON, "自定义体积空着不能派")?;
    app.type_text("label:自定义目标体积", "abc")?;
    app.wait_for(BAD_TARGET)?;
    app.clear("label:自定义目标体积")?;
    app.type_text("label:自定义目标体积", "150KB")?;
    app.wait_for_gone(BAD_TARGET, TASK_TIMEOUT)?;
    wait_enabled(&mut app, IMAGE_COMPRESS_BUTTON, "自定义体积填对了就能派")?;
    app.press("label:目标体积")?;
    app.press("100KB")?;
    wait_enabled(&mut app, IMAGE_COMPRESS_BUTTON, "换回 100KB")?;

    app.press(IMAGE_COMPRESS_BUTTON)?;
    app.wait_for("照片.jpg")?;
    app.wait_for_within(
        &format!(r"text:/^照片-compressed\.jpg · {SHOWN_SIZE}（原 {SHOWN_SIZE}，缩至 \d+%）$/"),
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert!(
        bytes_of(&product) <= TARGET_BYTES,
        "要压到 100KB 以内：{}",
        bytes_of(&product)
    );
    assert!(bytes_of(&product) < bytes_of(&photo));
    assert!(
        !scratch.path("线稿-compressed.png").exists()
            && !scratch.path("线稿-compressed.jpg").exists(),
        "不是 JPG 的不派任务"
    );

    // 回到页面：清单还在；清空后只拖 PNG——一张 JPG 都没有，提醒条直说，主按钮灰
    app.press(IMAGE_COMPRESS_PAGE)?;
    app.wait_for(&shown(&drawing))?;
    app.press("清空")?;
    app.wait_for(EMPTY_LEAD)?;
    app.drop_files(EMPTY_LEAD, vec![file_uri(&drawing)])?;
    app.wait_for(NONE_IS_JPEG)?;
    wait_disabled(&mut app, IMAGE_COMPRESS_BUTTON, "一张 JPG 都没有不能派")?;
    Ok(())
}

/// 新建图片：尺寸必填（空着不飘红，填错才红）；名字写成 .jpg 又没填底色——引擎会拒，这里先红字
/// 禁用，填了底色就能生成；产物落在选的目录，尺寸、格式与底色都对；大得离谱的尺寸引擎报一句
/// 人话，卡片如实写、不留文件
#[test]
fn a_blank_image_is_drawn_to_the_size_and_colour_you_type() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let elsewhere = scratch.path("别处");
    std::fs::create_dir(&elsewhere).map_err(|error| error.to_string())?;
    let product = elsewhere.join("底片.jpg");
    const BAD_SIZE: &str = "尺寸格式不对：800x600 / 55x90mm / a4";
    const TRANSPARENT_JPEG: &str = "这个格式存不了透明——填个底色（如 white），或把名字改成 .png";

    let mut app = start(None);
    app.first_render()?;
    app.press(IMAGE_NEW_PAGE)?;
    app.wait_for("生成空白占位图（可指定颜色与打印密度）")?;
    assert!(!app.screen().enabled(IMAGE_NEW_BUTTON)?);
    assert!(!app.shows(BAD_SIZE), "必填项空着只禁用、不飘红");

    app.type_text("label:尺寸", "640")?;
    app.wait_for(BAD_SIZE)?;
    app.clear("label:尺寸")?;
    app.type_text("label:尺寸", "640x480")?;
    app.wait_for_gone(BAD_SIZE, TASK_TIMEOUT)?;
    assert!(app.screen().enabled(IMAGE_NEW_BUTTON)?);

    // 存不了透明的格式不能配透明底色；不带 # 的十六进制颜色引擎也认，这里不拦
    app.type_text("label:名字", "底片.jpg")?;
    app.wait_for(TRANSPARENT_JPEG)?;
    assert!(!app.screen().enabled(IMAGE_NEW_BUTTON)?);
    app.type_text("label:颜色", "FFFFFF")?;
    app.wait_for_gone(TRANSPARENT_JPEG, TASK_TIMEOUT)?;
    assert!(app.screen().enabled(IMAGE_NEW_BUTTON)?);

    // 输出位置：缺省桌面；选一个目录
    app.wait_for(&format!("默认：{}", crate::paths::desktop_dir().display()))?;
    app.on_pick_paths(vec![elsewhere.clone()])?;
    app.press("label:选择输出位置")?;
    app.wait_for(&shown(&elsewhere))?;
    app.press(IMAGE_NEW_BUTTON)?;
    app.wait_for_within(&format!(r"text:/^底片\.jpg · {SHOWN_SIZE}$/"), TASK_TIMEOUT)?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    let info = engine_run(&scratch, &["image", "info", &shown(&product)]);
    assert!(
        info.contains("\"format\":\"jpeg\"")
            && info.contains("\"width\":640")
            && info.contains("\"height\":480"),
        "{info}"
    );
    // 底色是白：转成 BMP（独立解码一遍），数据区几乎全是 255
    let bitmap = scratch.path("底片.bmp");
    engine_run(
        &scratch,
        &["image", "convert", &shown(&product), &shown(&bitmap)],
    );
    let pixels = std::fs::read(&bitmap).expect("读 BMP");
    let white = pixels[200..].iter().filter(|byte| **byte == 255).count();
    assert!(
        white * 10 > (pixels.len() - 200) * 9,
        "该是白底：{} / {} 个字节是 255",
        white,
        pixels.len() - 200
    );

    // 大得离谱的尺寸：引擎报一句人话（此前是申请几十 GB 的缓冲，进程直接中止），不留文件
    app.press(IMAGE_NEW_PAGE)?;
    app.clear("label:尺寸")?;
    app.type_text("label:尺寸", "1e9x1e9")?;
    app.clear("label:名字")?;
    app.clear("label:颜色")?;
    app.press(IMAGE_NEW_BUTTON)?;
    app.wait_for_within(
        r"text:/尺寸超出上限（1000000000×1000000000）：每边最多 65535 像素、总计最多 5 亿像素/",
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert!(!elsewhere.join("空白图.png").exists(), "被拒时不留产物");
    Ok(())
}

/// 图片页的件带着设计的令牌：预览画框 200 高、宽按 4:3 约 267、白底描边圆角 8；提醒条是提醒色的
/// 浅底圆角 8、正文色 12 号字
#[test]
fn image_widgets_carry_the_design_colors_and_sizes() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    engine_run(&scratch, &["image", "new", "a.png", "10x10"]);
    let (mut app, styles) = start_styled();
    app.first_render()?;

    app.press(IMAGE_CONVERT_PAGE)?;
    browse(&mut app, vec![scratch.path("a.png")])?;
    app.wait_for(FRAME_LOADING)?;
    let (frame, frame_size) = style_of(
        &app,
        &styles,
        node_of(&app, "label:在 Finder 中显示：a.png")?,
    );
    assert_eq!(frame_size.1, 200.0, "画框 200 高：{frame_size:?}");
    assert!(
        (frame_size.0 - 266.5).abs() < 1.5,
        "宽按 4:3 约 267：{frame_size:?}"
    );
    assert_eq!(frame.background_color, token("zpack-surface"));
    assert_eq!(frame.border_radius.0, 8.0);
    assert_eq!(frame.borders.widths.top.0, 1.0);
    // 缺省窗口里主按钮不被挤出首屏：画框与主按钮都在窗口内
    let (_, cta_size) = style_of(&app, &styles, node_of(&app, IMAGE_CONVERT_BUTTON)?);
    assert_eq!(cta_size.1, 44.0);
    let cta_top = app
        .screen()
        .layout("role:button[转换]")?
        .ok_or("主按钮不在版面上")?
        .bounds
        .origin
        .y
        .0;
    assert!(
        cta_top + cta_size.1 <= VIEWPORT.1,
        "主按钮在首屏内：上沿 {cta_top}，高 {}，窗口高 {}",
        cta_size.1,
        VIEWPORT.1
    );

    // 提醒条：PNG 压不了
    app.press(IMAGE_COMPRESS_PAGE)?;
    browse(&mut app, vec![scratch.path("a.png")])?;
    app.wait_for(NONE_IS_JPEG)?;
    let banner_node = parent_of(&app, node_of(&app, &format!("text:{NONE_IS_JPEG}"))?);
    let (banner, _) = style_of(&app, &styles, banner_node);
    /// 颜色里的 RGB 三字节（最低一字节是透明度）
    const RGB: u32 = !0xff;
    assert_eq!(
        banner.background_color.0 & RGB,
        token("warning").0 & RGB,
        "提醒色的浅底"
    );
    assert_ne!(banner.background_color.0 & 0xff, 0, "浅底要透出来一点");
    assert_eq!(banner.border_radius.0, 8.0);
    let note = app.screen().span_style("text:/所选的都不是 JPG/")?;
    assert_eq!(note.font_size.0, 12.0);
    assert_eq!(note.color, token("foreground"));
    Ok(())
}

// ── 视频与音频 ──

/// 侧栏上的四页
const VIDEO_CONVERT_PAGE: &str = "视频转换";
const VIDEO_COMPRESS_PAGE: &str = "视频压缩";
const AUDIO_CONVERT_PAGE: &str = "音频转换";
const AUDIO_COMPRESS_PAGE: &str = "音频压缩";

/// 四颗主按钮（两个转换页的钮上都写「转换」，按无障碍名各自点名）
const VIDEO_CONVERT_BUTTON: &str = "role:button[转换]";
const VIDEO_COMPRESS_BUTTON: &str = "role:button[压缩视频]";
const AUDIO_CONVERT_BUTTON: &str = "role:button[转换]";
const AUDIO_COMPRESS_BUTTON: &str = "role:button[压缩音频]";

/// 四页没选文件时引导句的前半句
const VIDEO_EMPTY_LEAD: &str = "拖入视频，或";
const AUDIO_EMPTY_LEAD: &str = "拖入音频，或";

/// 校验红字与引擎的两句说明
const BAD_BITRATE: &str = "码率要 1–3200 的数字加 k，如 128k";
const BAD_SAMPLE_RATE: &str = "采样率要整数 Hz，如 44100";
const BAD_MEDIA_TARGET: &str = "体积要大于 0，如 100MB、2GB、65536";
const LOSSLESS_BITRATE: &str =
    "WAV / FLAC 是无损格式，码率不生效——清空这一项，或把输出格式换成 MP3 / M4A";
const WAV_POINTLESS: &str = "WAV 是无损格式，按码率压不下去";

/// 用引擎自带的 ffmpeg 造一个媒体夹具（不依赖系统装没装 ffmpeg）：`ffmpeg_args` 原样透传
fn make_media(scratch: &Scratch, name: &str, ffmpeg_args: &[&str]) -> PathBuf {
    let mut arguments: Vec<&str> = vec!["__ffmpeg", "-hide_banner", "-loglevel", "error"];
    arguments.extend(ffmpeg_args);
    arguments.push(name);
    engine_run(scratch, &arguments);
    scratch.path(name)
}

/// 四秒的测试图样 + 正弦音（h264 600k + aac 128k，约 400KB——够大，压到一半不会低于下限）
fn sample_video(scratch: &Scratch) -> PathBuf {
    make_media(
        scratch,
        "片头.mp4",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=duration=4:size=320x240:rate=25",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=4",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-b:v",
            "600k",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
        ],
    )
}

/// 三秒的正弦音：一个 WAV（无损）、一个 192k 的 MP3
fn sample_audio(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let wav = make_media(
        scratch,
        "旁白.wav",
        &["-f", "lavfi", "-i", "sine=frequency=440:duration=3"],
    );
    engine_run(
        scratch,
        &[
            "audio",
            "convert",
            "旁白.wav",
            "歌曲.mp3",
            "--bitrate",
            "192k",
        ],
    );
    (wav, scratch.path("歌曲.mp3"))
}

/// 视频转换：别的族拖不进来；拖进一个视频，输出格式选 MKV，产物落在源旁、容器真是 mkv；
/// 摘要说走了哪条路（编码都放得进新容器 = 无损直拷）
#[test]
fn a_video_converts_to_the_format_you_pick() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let source = sample_video(&scratch);
    let note = scratch.path("笔记.txt");
    std::fs::write(&note, "plain text").expect("写文件");

    let mut app = start(None);
    app.first_render()?;
    app.press(VIDEO_CONVERT_PAGE)?;
    app.wait_for(VIDEO_EMPTY_LEAD)?;
    assert!(
        !app.screen().enabled(VIDEO_CONVERT_BUTTON)?,
        "没选文件不能派"
    );

    // 纯文本认得出不是音视频：拒收并说一声
    app.drop_files(VIDEO_EMPTY_LEAD, vec![file_uri(&note)])?;
    app.wait_for("格式不支持：笔记.txt")?;
    app.drop_files(VIDEO_EMPTY_LEAD, vec![file_uri(&source)])?;
    app.wait_for(&format!(
        "已准备的视频 1 项共 {}，可拖拽替换，或",
        human_size(bytes_of(&source))
    ))?;
    app.wait_for(&shown(&source))?;
    // 选视频的框只要文件、单个
    app.press("label:选择要转换的视频")?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_files() && !dialog.picks_folders() && !dialog.multiple,
        "选视频的框只要一个文件：{dialog:?}"
    );
    app.press_key("Escape")?;

    // 输出格式：缺省 MP4，四种里选 MKV
    app.press("label:输出格式")?;
    app.wait_for("WebM")?;
    app.press("MKV")?;
    app.press(VIDEO_CONVERT_BUTTON)?;
    app.wait_for_within(
        &format!(r"text:/^片头\.mkv · {SHOWN_SIZE} · 无损直拷$/"),
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    let product = scratch.path("片头.mkv");
    assert!(product.is_file(), "产物落在源文件旁");
    let info = engine_run(&scratch, &["media", "info", "片头.mkv"]);
    assert!(
        info.contains("\"format\":\"matroska\""),
        "容器真是 mkv：{info}"
    );

    // 取消：回到空态
    app.press(VIDEO_CONVERT_PAGE)?;
    app.wait_for(&shown(&source))?;
    app.press("取消")?;
    app.wait_for(VIDEO_EMPTY_LEAD)?;
    Ok(())
}

/// 视频压缩：缺省压到原体积一半，摘要说原体积与压到百分之几；目标选得比源大时引擎直拷贝
/// （源已达标），摘要直说；自定义目标空着只禁用不飘红、分卷才认的模板这里不认、
/// 百分号前有空格引擎认得
#[test]
fn a_video_is_compressed_to_the_target_you_pick() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let source = sample_video(&scratch);

    let mut app = start(None);
    app.first_render()?;
    app.press(VIDEO_COMPRESS_PAGE)?;
    app.wait_for(VIDEO_EMPTY_LEAD)?;
    app.drop_files(VIDEO_EMPTY_LEAD, vec![file_uri(&source)])?;
    app.wait_for(&shown(&source))?;
    assert!(
        app.screen().enabled(VIDEO_COMPRESS_BUTTON)?,
        "缺省压到一半，选了文件就能派"
    );

    app.press(VIDEO_COMPRESS_BUTTON)?;
    app.wait_for_within(
        &format!(r"text:/^片头-compressed\.mp4 · {SHOWN_SIZE}（原 {SHOWN_SIZE}，压至 \d+%）$/"),
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    let compressed = scratch.path("片头-compressed.mp4");
    assert!(compressed.is_file(), "产物落在源文件旁");
    assert!(
        bytes_of(&compressed) < bytes_of(&source),
        "压到一半：{} → {}",
        bytes_of(&source),
        bytes_of(&compressed)
    );

    // 目标选 25MB（比源大得多）：不重编、直拷贝——此前引擎照目标码率重编，小片子会被「压」大
    app.press(VIDEO_COMPRESS_PAGE)?;
    app.wait_for(&shown(&source))?;
    app.press("label:目标体积")?;
    app.press("25MB")?;
    app.press(VIDEO_COMPRESS_BUTTON)?;
    app.wait_for_within(
        &format!(r"text:/^片头-compressed 2\.mp4 · {SHOWN_SIZE}（源已达标）$/"),
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    let copied = scratch.path("片头-compressed 2.mp4");
    assert!(copied.is_file());
    assert!(
        bytes_of(&copied) <= bytes_of(&source),
        "已达标是原样拷贝，不会变大：{} → {}",
        bytes_of(&source),
        bytes_of(&copied)
    );

    // 自定义目标
    app.press(VIDEO_COMPRESS_PAGE)?;
    app.wait_for(&shown(&source))?;
    app.press("label:目标体积")?;
    app.press("自定义…")?;
    wait_disabled(&mut app, VIDEO_COMPRESS_BUTTON, "自定义目标空着不能派")?;
    assert!(
        !app.shows("目标体积必填，如 80MB 或 50%"),
        "空着只禁用，不飘红"
    );
    app.type_text("label:自定义目标体积", "dvd5")?;
    app.wait_for(BAD_MEDIA_TARGET)?;
    app.clear("label:自定义目标体积")?;
    app.type_text("label:自定义目标体积", "50 %")?;
    app.wait_for_gone(BAD_MEDIA_TARGET, TASK_TIMEOUT)?;
    wait_enabled(&mut app, VIDEO_COMPRESS_BUTTON, "50 % 引擎认得")?;
    Ok(())
}

/// 音频转换：码率 / 采样率填了才生效，单声道并轨，输出格式定容器，产物落在源旁；校验与引擎
/// 同口径——`64 k`（k 前有空格）放行、`44100Hz`（引擎读整串）红字；输出换成无损的 WAV 时
/// 码率本来就不生效，红字指路、禁用
#[test]
fn audio_converts_with_the_quality_flags_you_fill() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let (wav, _) = sample_audio(&scratch);

    let mut app = start(None);
    app.first_render()?;
    app.press(AUDIO_CONVERT_PAGE)?;
    app.wait_for(AUDIO_EMPTY_LEAD)?;
    app.wait_for("视频会抽出音轨")?;
    browse(&mut app, vec![wav.clone()])?;
    app.wait_for(&shown(&wav))?;
    // 选音频的框也收视频（抽出音轨）
    app.press("label:选择音频或视频文件")?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_files() && !dialog.picks_folders() && !dialog.multiple,
        "选音频的框只要一个文件：{dialog:?}"
    );
    app.press_key("Escape")?;

    app.type_text("label:码率", "64k")?;
    app.type_text("label:采样率", "22050")?;
    app.press("label:单声道")?;
    app.press(AUDIO_CONVERT_BUTTON)?;
    app.wait_for_within(
        &format!(r"text:/^旁白\.mp3 · {SHOWN_SIZE} · 64k · 单声道$/"),
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    let product = scratch.path("旁白.mp3");
    assert!(product.is_file(), "产物落在源文件旁");
    let info = engine_run(&scratch, &["audio", "info", "旁白.mp3"]);
    assert!(
        info.contains("\"sample_rate\":22050") && info.contains("\"channels\":1"),
        "采样率与单声道都落地了：{info}"
    );

    // 回到页面：源文件与填过的旗标都还在
    app.press(AUDIO_CONVERT_PAGE)?;
    app.wait_for(&shown(&wav))?;
    // 码率：k 前有空格引擎认——不飘红
    app.clear("label:码率")?;
    app.type_text("label:码率", "64 k")?;
    assert!(!app.shows(BAD_BITRATE), "64 k 引擎认得，不该飘红");
    // 码率乱写：红字、禁用
    app.clear("label:码率")?;
    app.type_text("label:码率", "abc")?;
    app.wait_for(BAD_BITRATE)?;
    assert!(!app.screen().enabled(AUDIO_CONVERT_BUTTON)?);
    // 采样率：引擎读整串，带单位就拒——这里同款
    app.clear("label:码率")?;
    app.clear("label:采样率")?;
    app.type_text("label:采样率", "44100Hz")?;
    app.wait_for(BAD_SAMPLE_RATE)?;
    assert!(!app.screen().enabled(AUDIO_CONVERT_BUTTON)?);
    app.clear("label:采样率")?;
    wait_enabled(&mut app, AUDIO_CONVERT_BUTTON, "两样都清空就能派")?;

    // 输出换成无损的 WAV：码率本来就不生效
    app.type_text("label:码率", "128k")?;
    app.press("label:输出格式")?;
    app.wait_for("Opus")?;
    app.press("WAV")?;
    app.wait_for(LOSSLESS_BITRATE)?;
    assert!(!app.screen().enabled(AUDIO_CONVERT_BUTTON)?);
    app.clear("label:码率")?;
    app.wait_for_gone(LOSSLESS_BITRATE, TASK_TIMEOUT)?;
    wait_enabled(&mut app, AUDIO_CONVERT_BUTTON, "清空码率就能转")?;
    Ok(())
}

/// 音频压缩：码率留空压到原码率一半，产物保留源的扩展名、落在源旁，摘要说码率从多少降到多少；
/// WAV 是无损格式，按码率压不下去——任务卡上原样给出引擎的说明，不留产物
#[test]
fn audio_is_compressed_to_half_unless_told_otherwise() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let (wav, song) = sample_audio(&scratch);

    let mut app = start(None);
    app.first_render()?;
    app.press(AUDIO_COMPRESS_PAGE)?;
    app.wait_for(AUDIO_EMPTY_LEAD)?;
    assert!(
        !app.screen().enabled(AUDIO_COMPRESS_BUTTON)?,
        "没选文件不能派"
    );
    browse(&mut app, vec![song.clone()])?;
    app.wait_for(&shown(&song))?;
    // 码率乱写：红字、禁用；清空恢复
    app.type_text("label:目标码率", "3201k")?;
    app.wait_for(BAD_BITRATE)?;
    wait_disabled(&mut app, AUDIO_COMPRESS_BUTTON, "码率填错不能派")?;
    app.clear("label:目标码率")?;
    app.wait_for_gone(BAD_BITRATE, TASK_TIMEOUT)?;
    wait_enabled(&mut app, AUDIO_COMPRESS_BUTTON, "码率留空 = 压一半，能派")?;

    app.press(AUDIO_COMPRESS_BUTTON)?;
    app.wait_for_within(
        &format!(
            r"text:/^歌曲-compressed\.mp3 · {SHOWN_SIZE}（原 {SHOWN_SIZE}，压至 \d+%） · 192k → 96k$/"
        ),
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    let product = scratch.path("歌曲-compressed.mp3");
    assert!(product.is_file(), "产物落在源文件旁");
    assert!(bytes_of(&product) < bytes_of(&song), "真变小了");

    // WAV：无损格式按码率压不下去——引擎直说，卡片如实写
    app.press(AUDIO_COMPRESS_PAGE)?;
    browse(&mut app, vec![wav.clone()])?;
    app.wait_for(&shown(&wav))?;
    app.press(AUDIO_COMPRESS_BUTTON)?;
    app.wait_for_within(&format!("text:/{WAV_POINTLESS}/"), TASK_TIMEOUT)?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    assert!(
        !scratch.path("旁白-compressed.wav").exists(),
        "压不动不留产物"
    );
    Ok(())
}

/// 视频音频页的件带着设计的令牌：码率输入框与输出格式下拉 32 高白底描边圆角 8；主按钮 44 高
/// 品牌蓝圆角 8；音频转换页四行参数都在时主按钮仍在首屏内；单声道开关开了轨道着品牌蓝
#[test]
fn media_widgets_carry_the_design_colors_and_sizes() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let (wav, _) = sample_audio(&scratch);
    let (mut app, styles) = start_styled();
    app.first_render()?;

    app.press(AUDIO_CONVERT_PAGE)?;
    browse(&mut app, vec![wav])?;
    app.wait_for("视频会抽出音轨")?;

    // 码率输入框
    let (field, field_size) = style_of(&app, &styles, node_of(&app, "label:码率")?);
    assert_eq!(field_size.1, 32.0, "{field_size:?}");
    assert_eq!(field.background_color, token("zpack-surface"));
    assert_eq!(field.border_radius.0, 8.0);
    assert_eq!(field.borders.widths.top.0, 1.0);

    // 输出格式下拉
    let (trigger, trigger_size) = style_of(&app, &styles, node_of(&app, "label:输出格式")?);
    assert_eq!(trigger_size.1, 32.0, "{trigger_size:?}");
    assert_eq!(trigger.background_color, token("zpack-surface"));
    assert_eq!(trigger.border_radius.0, 8.0);
    assert_eq!(trigger.borders.widths.top.0, 1.0);

    // 主按钮：44 高品牌蓝，且四行参数都在时仍在首屏内
    let (cta, cta_size) = style_of(&app, &styles, node_of(&app, AUDIO_CONVERT_BUTTON)?);
    assert_eq!(cta.background_color, token("primary"));
    assert_eq!(cta.border_radius.0, 8.0);
    assert_eq!(cta_size.1, 44.0);
    let cta_top = app
        .screen()
        .layout(AUDIO_CONVERT_BUTTON)?
        .ok_or("主按钮不在版面上")?
        .bounds
        .origin
        .y
        .0;
    assert!(
        cta_top + cta_size.1 <= VIEWPORT.1,
        "主按钮在首屏内：上沿 {cta_top}，高 {}，窗口高 {}",
        cta_size.1,
        VIEWPORT.1
    );

    // 单声道开关：没开时没有品牌蓝，开了轨道着品牌蓝
    let brand_blue_under = |screen: &Screen| -> usize {
        let mut stack = vec![screen.id("label:单声道").expect("开关在屏上")];
        let mut found = 0;
        while let Some(node) = stack.pop() {
            for entry in screen
                .layout_nodes()
                .iter()
                .filter(|entry| entry.parent == node)
            {
                let branded = styles
                    .lock()
                    .unwrap()
                    .get(&entry.id)
                    .is_some_and(|style| style.background_color == token("primary"));
                found += usize::from(branded);
                stack.push(entry.id);
            }
        }
        found
    };
    assert_eq!(brand_blue_under(app.screen()), 0, "没开时轨道不该是品牌蓝");
    app.press("label:单声道")?;
    app.wait_until("开关开了", TASK_TIMEOUT, |screen| {
        brand_blue_under(screen) > 0
    })?;
    Ok(())
}

// ── 刻录光盘 ──

/// 刻录页在侧栏上的名字
const BURN_PAGE: &str = "刻录光盘";

/// 清单空着时引导句的前半句
const BURN_EMPTY_LEAD: &str = "拖入要刻录的文件、文件夹或镜像，或";

/// 有清单时引导句在屏上的形状
const BURN_LIST_LEAD: &str =
    r"text:/^已准备的刻录内容 \d+ 项共 \d+(\.\d+)?[KMGT]?B，可拖拽加入或$/";

/// 主按钮点不动时钮上的几句话（点得动是「刻录」）
const BURN_BLOCKED_NO_CONTENT: &str = "role:button[先放入刻录内容]";
const BURN_BLOCKED_NO_BURNER: &str = "role:button[未检测到刻录机]";
const BURN_BLOCKED_FAILED: &str = "role:button[刻录机检测失败]";
const BURN_BUTTON: &str = "role:button[刻录]";

/// 没收镜像时的提示
const BURN_REFUSAL: &str = "镜像文件（.iso / .img / .bin）只能单独刻录，已跳过 安装盘.iso";

/// 假引擎报的两台刻录机：一台里是可追加的 DVD+RW（天生覆盖写、不用擦），一台里是空白的 DVD-RW
#[cfg(unix)]
const FAKE_BURNERS: &str = r#"{"is_success":true,"data":{"devices":[{"index":0,"path":"/dev/disk2","vendor":"HL-DT-ST","product":"DVDRAM","media":"DVD+RW","status":"appendable"},{"index":1,"path":"/dev/disk3","vendor":"Pioneer","product":"BDR-209","media":"DVD-RW","status":"blank"}]}}"#;

/// 造一个假的引擎（一段 sh 脚本）：`zpack burn devices` 回 `devices_reply`、以 `devices_exit` 退出；
/// `zpack burn <输入…>` 把参数一行一个记进 `log`、回一个成功信封（封盘、先擦空过、镜像 1MB）；
/// 其余命令原样转给真引擎。有刻录机的流程没有硬件也走得到——而且这条路径上绝不会真的刻
#[cfg(unix)]
fn write_fake_engine(
    scratch: &Scratch,
    name: &str,
    devices_reply: &str,
    devices_exit: i32,
    log: &Path,
) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let real = locate::locate().expect("先构建引擎（cargo build -p zpack）");
    let script = scratch.path(name);
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh
if [ \"$1\" = burn ] && [ \"$2\" = devices ]; then
  printf '%s\\n' '{devices_reply}'
  exit {devices_exit}
fi
if [ \"$1\" = burn ]; then
  printf '%s\\n' \"$@\" > '{log}'
  printf '%s\\n' '{{\"is_success\":true,\"data\":{{\"image\":\"/tmp/zpack-fake-burn.iso\",\"size_bytes\":1048576,\"mode\":\"mastered\",\"close\":true,\"blank\":true}}}}'
  exit 0
fi
exec '{real}' \"$@\"
",
            log = log.display(),
            real = real.display(),
        ),
    )
    .expect("写假引擎");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("给执行位");
    script
}

/// 把「刻录速度」的滑杆从最左端拖到第 `step` 档。`label:刻录速度` 点到的是滑块自己（只有
/// 十几个点宽），位移要按轨道算：轨道在滑块的上一层的上一层，位移 = 轨道宽 × 档位 ÷ 段数
fn drag_speed_to(app: &mut Headless, step: usize) -> Result<(), String> {
    /// 轨道分成几段（七档）
    const SPEED_SEGMENTS: usize = 6;

    let thumb = node_of(app, "label:刻录速度")?;
    let track = parent_of(app, parent_of(app, thumb));
    let width = size_of_view(app, track).0;
    app.drag(
        "label:刻录速度",
        nsh_core::geometry::Point {
            x: px(width * step as f32 / SPEED_SEGMENTS as f32),
            y: px(0.0),
        },
        DragOptions::default(),
    )
}

/// 刻录页（真引擎）：页面一直露着——清单空着也看得见刻录机那一行；清单收文件夹与文件，镜像
/// 与别的东西凑不到一块就不收、说一声；两个选择框一个多选文件、一个挑文件夹；写入模式的说明
/// 跟着选择走；卷标填了存不下的字符就预告盘上实际写的；滑杆拖到哪一档旁边写什么；清除回到
/// 空态。主按钮从不点——真刻要硬件
#[test]
fn the_disc_page_collects_what_to_burn() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let photos = scratch.path("照片");
    std::fs::create_dir_all(&photos).map_err(|error| error.to_string())?;
    std::fs::write(photos.join("一张.jpg"), "not a jpeg").map_err(|error| error.to_string())?;
    let note = scratch.path("零散.txt");
    std::fs::write(&note, "hello").map_err(|error| error.to_string())?;
    let disc = scratch.path("安装盘.iso");
    std::fs::write(&disc, "CD001").map_err(|error| error.to_string())?;

    let (mut app, styles) = start_styled();
    app.first_render()?;
    app.press(BURN_PAGE)?;
    app.wait_for(BURN_EMPTY_LEAD)?;
    for row in ["刻录机", "卷标", "写入模式", "刻录速度"] {
        assert!(app.shows(row), "清单空着也露着「{row}」这一行");
    }
    wait_disabled(&mut app, BURN_BLOCKED_NO_CONTENT, "没放刻录内容不能派")?;

    // 写入模式下拉 32 高白底描边圆角 8；「刷新」与下拉同高
    let (trigger, trigger_size) = style_of(&app, &styles, node_of(&app, "label:写入模式")?);
    assert_eq!(trigger_size.1, 32.0, "{trigger_size:?}");
    assert_eq!(trigger.background_color, token("zpack-surface"));
    assert_eq!(trigger.border_radius.0, 8.0);
    assert_eq!(trigger.borders.widths.top.0, 1.0);
    let (_, refresh_size) = style_of(&app, &styles, node_of(&app, "role:button[刷新]")?);
    assert_eq!(refresh_size.1, 32.0, "{refresh_size:?}");
    // 四行参数都在、清单还空着时，主按钮仍在首屏内
    let (cta, cta_size) = style_of(&app, &styles, node_of(&app, BURN_BLOCKED_NO_CONTENT)?);
    let cta_top = app
        .screen()
        .layout(BURN_BLOCKED_NO_CONTENT)?
        .ok_or("主按钮不在版面上")?
        .bounds
        .origin
        .y
        .0;
    assert_eq!(cta_size.1, 44.0, "主按钮 44 高：{cta_size:?}");
    assert!(
        cta_top + cta_size.1 <= VIEWPORT.1,
        "主按钮在首屏内：上沿 {cta_top}，高 {}，窗口高 {}",
        cta_size.1,
        VIEWPORT.1
    );
    // 点不动时是浅灰底灰字，不是半透明
    assert_eq!(cta.background_color, token("zpack-surface-hover"));

    // 两个选择框：「浏览选择…」多选文件，「选择文件夹…」挑文件夹
    app.press(BROWSE_BUTTON)?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_files() && !dialog.picks_folders() && dialog.multiple,
        "选文件的框要能多选：{dialog:?}"
    );
    app.press("选择文件夹…")?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_folders() && !dialog.picks_files() && !dialog.multiple,
        "选文件夹的框只要文件夹：{dialog:?}"
    );
    app.press_key("Escape")?;

    // 清单：文件夹与文件；镜像与它们凑不到一块——不收、说一声
    app.drop_files(BURN_EMPTY_LEAD, vec![file_uri(&photos), file_uri(&note)])?;
    app.wait_for_within(BURN_LIST_LEAD, TASK_TIMEOUT)?;
    app.wait_for(&shown(&photos))?;
    app.wait_for(&shown(&note))?;
    app.drop_files(BROWSE_BUTTON, vec![file_uri(&disc)])?;
    app.wait_for(BURN_REFUSAL)?;
    assert!(!app.shows(&shown(&disc)), "镜像没收进来");
    // 只拖它一个才收：先清空
    app.press("清空")?;
    app.wait_for(BURN_EMPTY_LEAD)?;
    app.drop_files(BURN_EMPTY_LEAD, vec![file_uri(&disc)])?;
    app.wait_for(&shown(&disc))?;
    app.press("清空")?;
    app.wait_for(BURN_EMPTY_LEAD)?;

    // 写入模式：说明跟着选择走
    app.wait_for("不封盘，之后还能继续追加；已写入的内容不能删")?;
    app.press("label:写入模式")?;
    app.press("一次性烧录")?;
    app.wait_for("封盘定稿，这张盘之后不能再写；老 DVD 机/车机兼容最好")?;

    // 卷标：填了存不下的字符，下面预告盘上实际写的（接着填，预告跟着变）
    app.type_text("label:卷标", "我的 photos")?;
    app.wait_for("盘上会写成：PHOTOS——只收 A-Z、0-9 和下划线")?;
    app.type_text("label:卷标", "x")?;
    app.wait_for("盘上会写成：PHOTOSX——只收 A-Z、0-9 和下划线")?;

    // 速度：缺省「自动」，拖到第三档是 8x
    app.wait_for("自动")?;
    drag_speed_to(&mut app, 2)?;
    app.wait_for("8x")?;

    // 清除：回到空态，卷标也清掉
    app.press("role:button[清除]")?;
    app.wait_for(BURN_EMPTY_LEAD)?;
    app.wait_for_gone("盘上会写成：PHOTOSX——只收 A-Z、0-9 和下划线", TASK_TIMEOUT)?;
    wait_disabled(&mut app, BURN_BLOCKED_NO_CONTENT, "清空之后又没有刻录内容")?;

    // 这台机器没有光驱：主按钮写明原因（等数完）。有光驱的机器上不点它——真刻要硬件
    app.drop_files(BURN_EMPTY_LEAD, vec![file_uri(&note)])?;
    app.wait_until("数完刻录机", TASK_TIMEOUT, |screen| {
        screen
            .texts()
            .iter()
            .any(|text| *text == "未检测到刻录机" || text.starts_with("共 "))
    })?;
    if app.shows("未检测到刻录机") {
        wait_disabled(&mut app, BURN_BLOCKED_NO_BURNER, "没有刻录机不能派")?;
        assert!(app.shows("接上外接刻录机后再点「刷新」"));
    }
    Ok(())
}

/// 有刻录机的流程（假引擎答清单、记参数——不碰硬件）：下拉里是数到的两台，换一台跟着换盘；
/// DVD+RW 不用擦、没有擦空那一行，DVD-RW 有；清单、点名的刻录机、速度、写入模式、擦空、卷标
/// 一起交给引擎（输入在前、旗标在后）；一台都没数到、数失败了，主按钮各写各的原因
#[cfg(unix)]
#[test]
fn burning_hands_the_list_the_burner_and_the_options_to_the_engine() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let log = scratch.path("burn-args.txt");
    let photos = scratch.path("照片");
    std::fs::create_dir_all(photos.join("子目录")).map_err(|error| error.to_string())?;
    std::fs::write(photos.join("子目录/一张.jpg"), "not a jpeg")
        .map_err(|error| error.to_string())?;
    let note = scratch.path("零散.txt");
    std::fs::write(&note, "hello").map_err(|error| error.to_string())?;

    let pinned = locate::pin(write_fake_engine(
        &scratch,
        "fake-zpack",
        FAKE_BURNERS,
        0,
        &log,
    ));
    let (mut app, styles) = start_styled();
    app.first_render()?;
    app.press(BURN_PAGE)?;
    app.wait_for("共 2 台")?;
    app.wait_for("1 · HL-DT-ST DVDRAM · DVD+RW（可追加）")?;
    assert!(!app.shows("先擦空再烧"), "DVD+RW 天生覆盖写，不用擦");
    wait_disabled(&mut app, BURN_BLOCKED_NO_CONTENT, "还没放刻录内容")?;

    // 换第二台：擦得动的盘才出擦空那一行
    app.press("label:刻录机")?;
    let second = "2 · Pioneer BDR-209 · DVD-RW（空白）";
    app.wait_for(second)?;
    app.press(second)?;
    app.wait_for("清空这张DVD-RW后写入")?;
    app.press("label:先擦空再烧")?;

    // 写入模式与卷标
    app.press("label:写入模式")?;
    app.press("一次性烧录")?;
    app.wait_for("封盘定稿，这张盘之后不能再写；老 DVD 机/车机兼容最好")?;
    app.type_text("label:卷标", "我的 photos")?;
    app.wait_for("盘上会写成：PHOTOS——只收 A-Z、0-9 和下划线")?;
    drag_speed_to(&mut app, 2)?;
    app.wait_for("8x")?;

    // 清单齐了就能派；此刻页上点得动的东西都是手型（刻录机下拉、擦空开关也在）
    app.drop_files(BURN_EMPTY_LEAD, vec![file_uri(&photos), file_uri(&note)])?;
    app.wait_for_within(BURN_LIST_LEAD, TASK_TIMEOUT)?;
    wait_enabled(&mut app, BURN_BUTTON, "有刻录内容也有刻录机就能派")?;
    let bare = bare_hands(&app, &styles);
    assert!(
        bare.is_empty(),
        "刻录页上这些点得动的东西不是手型：{bare:?}"
    );

    app.press(BURN_BUTTON)?;
    app.wait_for_within(
        "text:/^刻录完成 · 镜像 1MB · 已封盘 · 先擦空过$/",
        TASK_TIMEOUT,
    )?;
    app.wait_for_gone(CANCEL_BUTTON, TASK_TIMEOUT)?;
    let written = std::fs::read_to_string(&log).map_err(|error| error.to_string())?;
    assert_eq!(
        written,
        format!(
            "burn\n{}\n{}\n--device\n1\n--speed\n8\n--mode\nmastered\n--blank\n--volid\n我的 photos\n",
            photos.display(),
            note.display()
        ),
        "清单在前、旗标在后，一台都没落"
    );
    drop(pinned);

    // 一台都没数到：下拉没了、下面说接哪儿；清单还在，主按钮写「未检测到刻录机」
    let pinned = locate::pin(write_fake_engine(
        &scratch,
        "fake-empty",
        r#"{"is_success":true,"data":{"devices":[]}}"#,
        0,
        &log,
    ));
    app.press(BURN_PAGE)?;
    app.wait_for("未检测到刻录机")?;
    app.wait_for("接上外接刻录机后再点「刷新」")?;
    wait_disabled(&mut app, BURN_BLOCKED_NO_BURNER, "没有刻录机不能派")?;
    assert!(!app.shows("先擦空再烧"), "没有刻录机就没有盘可擦");
    drop(pinned);

    // 数失败了：原因进红字，主按钮写「刻录机检测失败」
    let _pinned = locate::pin(write_fake_engine(
        &scratch,
        "fake-failing",
        r#"{"is_success":false,"error_info":"暂不支持 Windows：还没接系统的 IMAPI2"}"#,
        1,
        &log,
    ));
    app.press("role:button[刷新]")?;
    app.wait_for("暂不支持 Windows：还没接系统的 IMAPI2")?;
    app.wait_for("检测失败")?;
    wait_disabled(&mut app, BURN_BLOCKED_FAILED, "数不出刻录机不能派")?;
    Ok(())
}

// ── 归档浏览 ──

/// 归档页在侧栏上的名字
const ARCHIVE_PAGE: &str = "归档浏览";

/// 空态邀请的标题
const ARCHIVE_EMPTY_TITLE: &str = "拖入归档查看内容";

/// 选了归档时引导句在屏上的形状（拖放的目标也点它）
const ARCHIVE_SELECTED_LEAD: &str = r"text:/^已选定归档 .+，可拖入替换，或$/";

/// 体检行在屏上的形状：格式、文件数、解压后的体积、归档的体积
const ARCHIVE_PROBE: &str = r"text:/^(ZIP|7Z) · \d+ 个文件 · 解压后 \d+B · 归档 \d+B( · 已加密)?$/";

/// 「校验归档」钮（校验中置灰，还在屏上）
const CHECK_BUTTON: &str = "role:button[校验归档]";

/// 行动行里交给解压台的钮
const EXTRACT_IT_BUTTON: &str = "role:button[解压这个归档]";

/// 校验结论在屏上的形状
const ALL_PASSED: &str = r"text:/^全部通过 · \d+ 条目$/";
const CHECK_FAILED: &str = r"text:/^\d+ 处没通过$/";

/// 把一个整存（`--level 0`）的 zip 里头一处 `needle` 改掉一个字节：清单照列得出，校验点名 CRC
fn corrupt_stored_zip(scratch: &Scratch, source: &str, target: &str, needle: &[u8]) -> PathBuf {
    let mut bytes = std::fs::read(scratch.path(source)).expect("读夹具");
    let at = bytes
        .windows(needle.len())
        .position(|window| window == needle)
        .expect("夹具里找得到这段内容");
    bytes[at] ^= 0xff;
    let target = scratch.path(target);
    std::fs::write(&target, bytes).expect("写坏归档");
    target
}

/// 归档页（真引擎）：选一个归档——体检行报格式、条数与体积，内容清单列出每一条的名字与体积；
/// 校验归档逐条核过说「全部通过」；坏归档清单照列得出、校验点名哪一条坏了；换归档时上一档的
/// 校验结论不留下；不是归档的文件体检行红字照实说；移出回到空态
#[test]
fn the_archive_page_lists_and_checks_what_you_pick() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    std::fs::write(scratch.path("a.txt"), "hellohello").expect("写文件");
    std::fs::create_dir(scratch.path("sub")).expect("建目录");
    std::fs::write(scratch.path("sub/b.txt"), "hi").expect("写文件");
    engine_run(
        &scratch,
        &[
            "compress",
            "a.txt",
            "sub",
            "--output",
            "资料.zip",
            "--level",
            "0",
        ],
    );
    let archive = scratch.path("资料.zip");
    let broken = corrupt_stored_zip(&scratch, "资料.zip", "坏的.zip", b"hellohello");
    let text = scratch.path("a.txt");

    let mut app = start(None);
    app.first_render()?;
    app.press(ARCHIVE_PAGE)?;
    app.wait_for(ARCHIVE_EMPTY_TITLE)?;
    assert!(app.shows("不解压看清单、逐条校验完整性：ZIP · 7Z · RAR · TAR 系 · ISO · CAB · WIM"));

    browse(&mut app, vec![archive.clone()])?;
    app.wait_for_within(ARCHIVE_SELECTED_LEAD, TASK_TIMEOUT)?;
    app.wait_for(&shown(&archive))?;
    app.wait_for_within(
        r"text:/^ZIP · 2 个文件 · 解压后 12B · 归档 \d+B$/",
        TASK_TIMEOUT,
    )?;
    app.wait_for("内容清单 · 2 条")?;
    app.wait_for("sub/b.txt")?;
    let dialog = last_open_dialog(app.screen())?;
    assert!(
        dialog.picks_files() && !dialog.picks_folders(),
        "选归档的框只要文件：{dialog:?}"
    );
    assert!(!dialog.multiple, "一次只看一档：{dialog:?}");
    assert_eq!(dialog.title.as_deref(), Some("选择归档文件"));
    assert!(!app.shows("筛选"), "条目放得下一屏就不该出筛选框");

    app.press(CHECK_BUTTON)?;
    app.wait_for_within(ALL_PASSED, TASK_TIMEOUT)?;
    app.wait_for("全部通过 · 2 条目")?;

    // 坏归档拖进来替换：清单照列得出，上一档的校验结论不留下；校验点名哪一条坏了
    app.drop_files(ARCHIVE_SELECTED_LEAD, vec![file_uri(&broken)])?;
    app.wait_for(&shown(&broken))?;
    app.wait_for_within(
        r"text:/^ZIP · 2 个文件 · 解压后 12B · 归档 \d+B$/",
        TASK_TIMEOUT,
    )?;
    assert!(
        !app.shows("全部通过 · 2 条目"),
        "换了归档，上一档的结论不留下"
    );
    app.press(CHECK_BUTTON)?;
    app.wait_for_within(CHECK_FAILED, TASK_TIMEOUT)?;
    app.wait_for("1 处没通过")?;
    app.wait_for(r"text:/^CRC 校验失败: a\.txt: /")?;

    // 不是归档的文件：体检行红字照实说，清单不出；引擎的判语浮出成提示
    app.drop_files(ARCHIVE_SELECTED_LEAD, vec![file_uri(&text)])?;
    app.wait_for(
        r"text:/^无法识别的归档格式: .*（支持 zip/7z/rar/tar 系/gzip/bzip2/zstd/xz/lz4/\.001 分卷）$/",
    )?;
    assert!(!app.shows("内容清单 · 2 条"));
    app.wait_for("格式不支持：a.txt")?;
    let probe = app.screen().span_style(r"text:/^无法识别的归档格式: /")?;
    assert_eq!(probe.color, token("destructive"), "文件的问题用红字");

    // 移出：回到空态邀请
    app.press(REMOVE_BADGE)?;
    app.wait_for(ARCHIVE_EMPTY_TITLE)?;
    Ok(())
}

/// 加密归档：条目加密的 zip 不给密码也列得出，体检报「已加密」、密码行的提示跟着变；不给密码
/// 校验判没通过；给了密码逐条解密校验通过。加密头的 7z 没密码连条目都列不出——打完密码停手，
/// 清单自己出来。「解压这个归档」把归档与密码一并交给解压台
#[test]
fn encrypted_archives_need_their_password_to_list_and_check() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    std::fs::write(scratch.path("secret.txt"), "top secret").expect("写文件");
    engine_run(
        &scratch,
        &[
            "compress",
            "secret.txt",
            "--output",
            "secret.zip",
            "--password",
            "pw",
        ],
    );
    engine_run(
        &scratch,
        &[
            "compress",
            "secret.txt",
            "--output",
            "locked.7z",
            "--password",
            "pw",
        ],
    );
    let zipped = scratch.path("secret.zip");
    let locked = scratch.path("locked.7z");

    let mut app = start(None);
    app.first_render()?;
    app.press(ARCHIVE_PAGE)?;
    browse(&mut app, vec![zipped.clone()])?;
    app.wait_for_within(
        r"text:/^ZIP · 1 个文件 · 解压后 10B · 归档 \d+B · 已加密$/",
        TASK_TIMEOUT,
    )?;
    app.wait_for("归档已加密")?;
    app.wait_for("secret.txt")?;
    app.press(CHECK_BUTTON)?;
    app.wait_for_within(CHECK_FAILED, TASK_TIMEOUT)?;
    app.wait_for(r"text:/^加密条目未校验（WinZip AES-256，需要 --password）: secret\.txt$/")?;

    // 打了密码：没通过的结论作废，逐条解密校验通过
    app.type_text("label:归档密码", "pw")?;
    app.wait_for_gone(CHECK_FAILED, TASK_TIMEOUT)?;
    app.press(CHECK_BUTTON)?;
    app.wait_for_within(ALL_PASSED, TASK_TIMEOUT)?;

    // 加密头的 7z：没密码列不出——体检行红字说明要密码，密码行的提示也直说加了密
    browse(&mut app, vec![locked.clone()])?;
    app.wait_for("无法读取 7z 归档: 归档已加密（7z）：需要 --password 提供密码")?;
    app.wait_for(r"text:/^归档已加密$/")?;
    assert!(!app.shows("secret.txt"), "没密码列不出条目");
    assert_eq!(
        app.screen().input_text("label:归档密码")?,
        Some(""),
        "换了归档，密码重置"
    );
    // 密码给错：体检行换成密码错，提示照旧说加了密
    app.type_text("label:归档密码", "nope")?;
    app.wait_for_within("无法读取 7z 归档: 密码错误或归档损坏", TASK_TIMEOUT)?;
    app.wait_for(r"text:/^归档已加密$/")?;
    // 换成对的密码（先清空——驱动是往后敲字的）：打完停手，清单自己出来
    app.clear("label:归档密码")?;
    app.type_text("label:归档密码", "pw")?;
    app.wait_for_within(
        r"text:/^7Z · 1 个文件 · 解压后 10B · 归档 \d+B · 已加密$/",
        TASK_TIMEOUT,
    )?;
    app.wait_for("内容清单 · 1 条")?;
    app.press(CHECK_BUTTON)?;
    app.wait_for_within(ALL_PASSED, TASK_TIMEOUT)?;

    // 交给解压台：归档与密码一并带过去，解得出
    app.press(EXTRACT_IT_BUTTON)?;
    app.wait_for_within(
        r"text:/^已选定归档 locked\.7z，可拖入替换，或$/",
        TASK_TIMEOUT,
    )?;
    assert_eq!(app.screen().input_text("label:解压密码")?, Some("pw"));
    app.press(EXTRACT_BUTTON)?;
    wait_for_file(
        &mut app,
        &scratch.path("locked").join("secret.txt"),
        "解出的文件",
    )?;
    Ok(())
}

/// 十万条的包也只画前 500 条：脚注说明还有多少，筛选框按名字找其余的；筛选落空有一句话
#[test]
fn a_huge_listing_is_capped_and_the_filter_finds_the_rest() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    let folder = scratch.path("many");
    std::fs::create_dir(&folder).expect("建目录");
    for number in 0..600 {
        std::fs::write(folder.join(format!("f{number:03}.txt")), "x").expect("写文件");
    }
    engine_run(&scratch, &["compress", "many", "--output", "many.zip"]);
    let archive = scratch.path("many.zip");

    let mut app = start(None);
    app.first_render()?;
    app.press(ARCHIVE_PAGE)?;
    browse(&mut app, vec![archive.clone()])?;
    app.wait_for("内容清单 · 600 条")?;
    app.wait_for("…仅显示前 500 条，共 600 条（上面的筛选框找其余的）")?;
    app.wait_for("many/f000.txt")?;
    assert!(
        !app.shows("many/f599.txt"),
        "第 600 条不在画出来的 500 条里"
    );

    app.type_text("label:筛选", "f59")?;
    app.wait_for("内容清单 · 10 / 600 条")?;
    app.wait_for("many/f599.txt")?;
    assert!(!app.shows("…仅显示前 500 条，共 600 条（上面的筛选框找其余的）"));

    app.clear("label:筛选")?;
    app.type_text("label:筛选", "zzz")?;
    app.wait_for("内容清单 · 0 / 600 条")?;
    app.wait_for("没有名字里带「zzz」的条目")?;
    Ok(())
}

/// 单文件压缩流（gzip / bzip2 / xz …）没有内容清单：体检行灰字说明白——不是红字，文件没坏——
/// 照样校验得过。压缩壳在开头就断了的归档：体检行红字说损坏，校验把结论带回
#[test]
fn a_single_stream_has_no_listing_but_still_checks() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    std::fs::write(scratch.path("note.txt"), "single stream payload\n").expect("写文件");
    // 引擎只写 zip / tar 系：单文件流拿系统的 gzip 造
    let gzip = std::process::Command::new("gzip")
        .args(["-k", "-n", "note.txt"])
        .current_dir(&scratch.0)
        .output()
        .expect("起 gzip 造夹具");
    assert!(
        gzip.status.success(),
        "gzip 没成：{}",
        String::from_utf8_lossy(&gzip.stderr)
    );
    let plain = scratch.path("note.txt.gz");
    let mut cut = std::fs::read(&plain).expect("读夹具");
    cut.truncate(20);
    let severed = scratch.path("cut.gz");
    std::fs::write(&severed, &cut).expect("写夹具");
    drop(cut);

    let mut app = start(None);
    app.first_render()?;
    app.press(ARCHIVE_PAGE)?;
    browse(&mut app, vec![plain.clone()])?;
    let note = "gzip 格式是单个文件的压缩流，没有内容清单——可以直接解压或校验";
    app.wait_for(note)?;
    assert!(!app.shows("内容清单 · 0 条"), "没有清单就不出清单卡");
    let probe = app.screen().span_style(&format!("text:{note}"))?;
    assert_eq!(
        probe.color,
        token("muted-foreground"),
        "不是文件坏了，不用红字"
    );
    app.press(CHECK_BUTTON)?;
    app.wait_for("全部通过 · 1 条目")?;

    browse(&mut app, vec![severed.clone()])?;
    app.wait_for("无法读取 gzip 归档: gzip 流被截断（数据不完整）")?;
    assert!(
        !app.shows("全部通过 · 1 条目"),
        "换了归档，上一档的结论不留下"
    );
    app.press(CHECK_BUTTON)?;
    app.wait_for("1 处没通过")?;
    app.wait_for("gzip 流被截断（数据不完整）")?;
    Ok(())
}

/// 归档页的件带着设计的令牌：「校验归档」26 高描边圆角 8；「解压这个归档」与主按钮同高 44、圆角 8；
/// 结论 13 号、明细 12 号红字；清单行 13 号，体积 12 号灰字
#[test]
fn archive_widgets_carry_the_design_tokens() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    require_engine();
    let scratch = Scratch::new();
    // 归档的体积槽与清单行的体积不能是同一串字：1000 字节的文件，zip 要大出一百多字节
    let content: Vec<u8> = std::iter::repeat_n(b'x', 1000).collect();
    std::fs::write(scratch.path("a.txt"), &content).expect("写文件");
    engine_run(
        &scratch,
        &["compress", "a.txt", "--output", "a.zip", "--level", "0"],
    );
    let broken = corrupt_stored_zip(&scratch, "a.zip", "broken.zip", &content[..16]);

    let (mut app, styles) = start_styled();
    app.first_render()?;
    app.press(ARCHIVE_PAGE)?;
    browse(&mut app, vec![broken])?;
    app.wait_for("a.txt")?;

    let (check, check_size) = style_of(&app, &styles, node_of(&app, CHECK_BUTTON)?);
    assert_eq!(check_size.1, 26.0, "{check_size:?}");
    assert_eq!(check.border_radius.0, 8.0);
    assert_eq!(check.borders.widths.top.0, 1.0);
    let (extract, extract_size) = style_of(&app, &styles, node_of(&app, EXTRACT_IT_BUTTON)?);
    assert_eq!(extract_size.1, 44.0, "与主按钮同高：{extract_size:?}");
    assert_eq!(extract.border_radius.0, 8.0);

    let name = app.screen().span_style(r"text:/^a\.txt$/")?;
    assert_eq!(name.font_size.0, 13.0);
    // 裸 `text:` 是子串匹配：体检行里也有「解压后 1000B」，这里要整段相等
    let size = app.screen().span_style(r"text:/^1000B$/")?;
    assert_eq!(size.font_size.0, 12.0);
    assert_eq!(size.color, token("muted-foreground"));

    app.press(CHECK_BUTTON)?;
    app.wait_for("1 处没通过")?;
    let verdict = app.screen().span_style(r"text:/^1 处没通过$/")?;
    assert_eq!(verdict.font_size.0, 13.0);
    assert_eq!(verdict.color, token("destructive"));
    let failure = app.screen().span_style(r"text:/^CRC 校验失败: a\.txt: /")?;
    assert_eq!(failure.font_size.0, 12.0);
    assert_eq!(failure.color, token("destructive"));
    Ok(())
}

/// 侧栏「设置」项的左右缩进与宽度要和分组导航项、钉底的「处理台」完全对齐，
/// 且落在「随机生成」之下，不贴侧栏边缘
#[test]
fn sidebar_settings_aligns_with_other_nav_items() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    let mut app = start(None);
    app.first_render()?;

    let compress = app
        .screen()
        .layout("label:压缩台")?
        .ok_or("侧栏没有压缩台")?
        .bounds;
    let random = app
        .screen()
        .layout("label:随机生成")?
        .ok_or("侧栏没有随机生成")?
        .bounds;
    let settings = app
        .screen()
        .layout("label:设置")?
        .ok_or("侧栏没有设置")?
        .bounds;
    let tasks = app
        .screen()
        .layout("label:处理台")?
        .ok_or("侧栏没有处理台")?
        .bounds;

    assert_eq!(
        (settings.origin.x.0, settings.size.width.0),
        (compress.origin.x.0, compress.size.width.0),
        "设置({settings:?}) 应与压缩台({compress:?}) 左右对齐"
    );
    assert_eq!(
        (settings.origin.x.0, settings.size.width.0),
        (tasks.origin.x.0, tasks.size.width.0),
        "设置({settings:?}) 应与处理台({tasks:?}) 左右对齐"
    );
    assert!(
        settings.origin.y.0 > random.origin.y.0,
        "设置({settings:?}) 应在随机生成({random:?}) 下方"
    );
    Ok(())
}

/// 界面缩放：设置页切到 125% 后字号与侧栏宽度同步放大、侧栏各项依然对齐，落盘重开后保持；
/// Windows 平台未设偏好时缺省落到 115%
#[test]
fn ui_scale_resizes_shell_persists_and_defaults_higher_on_windows() -> Result<(), String> {
    let _serial = one_app_at_a_time();
    let storage = Arc::new(MemoryStorage::new([]));
    let mut app = start(Some(Arc::clone(&storage)));
    app.wait_for(BROWSE_BUTTON)?;
    let base_compress = app
        .screen()
        .layout("label:压缩台")?
        .ok_or("侧栏没有压缩台")?
        .bounds;

    app.press("设置")?;
    app.wait_for("界面缩放")?;
    assert!(chosen(&app.screen(), "100%"), "macOS 默认应选中 100%");
    let base_font = app.screen().span_style("text:界面缩放")?.font_size.0;
    assert_eq!(base_font, 13.0);

    app.press("125%")?;
    app.wait_until("125% 被选中", TASK_TIMEOUT, |screen| {
        chosen(screen, "125%")
    })?;
    let scaled_font = app.screen().span_style("text:界面缩放")?.font_size.0;
    assert_eq!(scaled_font, 16.5, "13 * 1.25 四舍五入到 0.5pt 应为 16.5");

    let scaled_compress = app
        .screen()
        .layout("label:压缩台")?
        .ok_or("侧栏没有压缩台")?
        .bounds;
    let scaled_settings = app
        .screen()
        .layout("label:设置")?
        .ok_or("侧栏没有设置")?
        .bounds;
    assert!(
        scaled_compress.size.width.0 > base_compress.size.width.0,
        "放大后侧栏导航项应随之变宽：{scaled_compress:?} vs {base_compress:?}"
    );
    assert_eq!(
        (scaled_settings.origin.x.0, scaled_settings.size.width.0),
        (scaled_compress.origin.x.0, scaled_compress.size.width.0),
        "放大后设置项依然与压缩台对齐"
    );

    let saved = storage
        .entries()
        .get("settings")
        .cloned()
        .unwrap_or_default();
    assert!(saved.contains("\"125\""), "存储里要记着 125：{saved}");

    let mut reopened = start(Some(Arc::clone(&storage)));
    reopened.wait_for(BROWSE_BUTTON)?;
    reopened.press("设置")?;
    reopened.wait_until("重开还是 125%", TASK_TIMEOUT, |screen| {
        chosen(screen, "125%")
    })?;
    assert_eq!(reopened.screen().span_style("text:界面缩放")?.font_size.0, 16.5);
    drop(reopened);

    // Windows 未设偏好时缺省 115%
    let mut windows_app = Headless::start(EngineConfig {
        viewport: nsh_core::geometry::size(px(VIEWPORT.0), px(VIEWPORT.1)),
        environment: Environment {
            os: Os::Windows,
            idiom: Idiom::Desktop,
            file_requests: true,
            ..Environment::default()
        },
        ..EngineConfig::new(crate::root())
    })
    .expect("起 Windows 无头引擎");
    windows_app.wait_for(BROWSE_BUTTON)?;
    windows_app.press("设置")?;
    windows_app.wait_until("Windows 默认 115%", TASK_TIMEOUT, |screen| {
        chosen(screen, "115%")
    })?;
    assert_eq!(
        windows_app.screen().span_style("text:界面缩放")?.font_size.0,
        15.0
    );
    Ok(())
}
