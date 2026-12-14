//! 可拖拽排序的清单。NSH 与组件库都没有现成的可排序清单（Tree 的文档明说拖拽排序不在它的
//! 范围）——这里用原生件拼一套：每一行是手势把手（按住竖向拖过阈值才接管，点一下不接管，
//! 行里的钮照常点），拖动中的行跟着抬起量走，夹在起点与落点之间的行让位一个行高，松手落位。
//! 行高不齐（路径会换行），所以逐行量高来算落点。
//!
//! 清单的内容与顺序由调用方的信号管，这里只报「第 from 行落到了第 to 行」。

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use nsh_core::PanActivation;
use nsh_core::prelude::*;

use super::colors;

/// 按住后竖向拖过这么多点才开始拖这一行
const DRAG_SLOP: f32 = 4.0;

/// 竖向还没到位、横向先挪了这么多点：这次拖动不是排序，行不再接管（让给周围的手势）
const DRAG_ACROSS_LIMIT: f32 = 12.0;

/// 让位的行平移过去的时长（毫秒）
const SHIFT_MS: f32 = 150.0;

/// 松手后滑进槽里的时长（毫秒）
const SETTLE_MS: f32 = 140.0;

/// 一次拖动：哪一行、此刻落到了第几行
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Drag {
    from: usize,
    to: usize,
}

/// 这一行此刻是否被鼠标悬着（行内容里的浮现钮靠它）；由清单在画每一行之前交下去
#[derive(Clone, Copy)]
pub(crate) struct RowHover(pub(crate) Signal<bool>);

/// 一行的让位动画值，与上一次命令它去的值（一样就不重复下命令）
struct RowShift {
    value: AnimatedValue,
    commanded: f32,
}

/// 清单的共享状态
#[derive(Clone, Copy)]
struct List {
    drag: Signal<Option<Drag>>,
    /// 每一行的高（下标即行号）
    heights: Signal<Vec<f32>>,
    /// 各行的让位动画值，按行的键存
    shifts: Stored<HashMap<String, RowShift>>,
}

/// 可拖拽排序的清单。`row` 画一行的内容（不用管拖动）；`on_drop` 在一行落到新位置时被调
pub(crate) fn reorder_list<T: Clone + PartialEq + 'static>(
    items: Signal<Vec<T>>,
    key: impl Fn(&T) -> String + 'static,
    on_drop: impl Fn(usize, usize) + 'static,
    row: impl Fn(ReadSignal<T>, ReadSignal<usize>) -> AnyElement + 'static,
) -> AnyElement {
    let list = List {
        drag: signal(None),
        heights: signal(Vec::new()),
        shifts: stored(HashMap::new()),
    };
    let key: Rc<dyn Fn(&T) -> String> = Rc::new(key);
    let on_drop: Rc<dyn Fn(usize, usize)> = Rc::new(on_drop);
    each(
        items,
        {
            let key = Rc::clone(&key);
            move |item| key(item)
        },
        move |item, index| {
            let item_key = item.with_untracked(|item| key(item));
            // 行闭包是 Fn（每一行各调一次）：里面的事件闭包要各拿一份，不能把外层的搬走
            let move_key = Rc::clone(&key);
            let drop_key = Rc::clone(&key);
            let drop_hook = Rc::clone(&on_drop);
            let abort_key = Rc::clone(&key);
            let lift = animated_value(0.0);
            // 上一次命令抬起量去的值（动画值只能异步读，松手时要立刻知道）
            let lifted = Rc::new(Cell::new(0.0));
            let shift = animated_value(0.0);
            list.shifts.with(|shifts| {
                shifts.insert(
                    item_key.clone(),
                    RowShift {
                        value: shift,
                        commanded: 0.0,
                    },
                );
            });
            cleanup({
                let list = list;
                move || {
                    let _ = list.shifts.try_with(|shifts| shifts.remove(&item_key));
                }
            });
            let hovered = signal(false);
            provide_context(RowHover(hovered));
            // 这一行此刻是不是被拖的那一行（读了就跟着变）
            let dragging = move || {
                list.drag
                    .with(|drag| drag.is_some_and(|drag| drag.from == index.get()))
            };

            view()
                .on_layout({
                    let list = list;
                    move |frame: &Bounds<Points>| report_height(list, index, frame.size.height.0)
                })
                .bind_translate_y(&lift.add(&shift))
                .z_index(move || i32::from(dragging()))
                .bg(move || {
                    if dragging() {
                        colors::surface()
                    } else {
                        AdaptiveColor::TRANSPARENT
                    }
                })
                .style_when(dragging, |style| style.shadow_sm())
                .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
                .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
                .hover(|style| style.bg(colors::surface_hover()))
                .cursor(move || {
                    if dragging() {
                        Cursor::Grabbing
                    } else {
                        Cursor::Grab
                    }
                })
                // 竖向拖过阈值才接管：竖向还没到位、横向先挪开就不算排序。交给平台按轴向裁决——
                // 一旦接管，外层的滚动视图抢不走；已有一次拖动在手上就不再接
                .claim_touches(
                    TouchClaim::on_pan(PanActivation::vertical(
                        px(DRAG_SLOP),
                        px(DRAG_ACROSS_LIMIT),
                    ))
                    .ask({
                        let list = list;
                        move |request: &ClaimRequest| {
                            if list.drag.with_untracked(Option::is_none) {
                                request.claim();
                            }
                        }
                    }),
                )
                .keep_touches(true)
                .on_responder_grant({
                    let lifted = Rc::clone(&lifted);
                    move |_: &ResponderEvent| {
                        lifted.set(0.0);
                        lift.set(0.0);
                        list.drag.set(Some(Drag {
                            from: index.get_untracked(),
                            to: index.get_untracked(),
                        }));
                    }
                })
                .on_responder_move({
                    let lifted = Rc::clone(&lifted);
                    move |event: &ResponderEvent| {
                        let lift_by = event.gesture.delta.y.0;
                        lifted.set(lift_by);
                        lift.set(lift_by);
                        let from = index.get_untracked();
                        let to =
                            target_index(&list.heights.with_untracked(Vec::clone), from, lift_by);
                        let crossed = list
                            .drag
                            .with_untracked(|drag| drag.is_some_and(|drag| drag.to != to));
                        if crossed {
                            list.drag.update(|drag| {
                                if let Some(drag) = drag {
                                    drag.to = to;
                                }
                            });
                            settle_shifts(list, items, &*move_key, Some(Drag { from, to }), true);
                        }
                    }
                })
                .on_responder_release({
                    let lifted = Rc::clone(&lifted);
                    move |_: &ResponderEvent| {
                        finish(list, items, &*drop_key, lift, &lifted, &*drop_hook)
                    }
                })
                .on_responder_terminate({
                    move |_: &ResponderEvent| abort(list, items, &*abort_key, lift)
                })
                .child(row(item, index))
                .into_element()
        },
    )
}

/// 松手：其余行回原位（清单同一帧换顺序，所以不动画），落点变了就报给调用方，
/// 被拖的行从指针所在处滑进槽里；没挪窝就滑回原位
fn finish<T: Clone + PartialEq + 'static>(
    list: List,
    items: Signal<Vec<T>>,
    key: &dyn Fn(&T) -> String,
    lift: AnimatedValue,
    lifted: &Cell<f32>,
    on_drop: &dyn Fn(usize, usize),
) {
    let Some(drag) = list.drag.with_untracked(|drag| *drag) else {
        return;
    };
    list.drag.set(None);
    settle_shifts(list, items, key, None, false);
    if drag.from == drag.to {
        lift.timing(0.0, SETTLE_MS, Easing::EaseOut);
        return;
    }
    // 清单马上换顺序，这一行的原位跟着挪了：先把抬起量换成相对新位置的（指针还在原地），
    // 再滑进槽里
    let heights = list.heights.with_untracked(Vec::clone);
    lift.set(lifted.get() - distance_moved(&heights, drag));
    on_drop(drag.from, drag.to);
    lift.timing(0.0, SETTLE_MS, Easing::EaseOut);
}

/// 手势被别的元素接走、或被系统打断：什么都没落位，被拖的行与让位的行都回去
fn abort<T: Clone + PartialEq + 'static>(
    list: List,
    items: Signal<Vec<T>>,
    key: &dyn Fn(&T) -> String,
    lift: AnimatedValue,
) {
    if list.drag.with_untracked(Option::is_none) {
        return;
    }
    list.drag.set(None);
    settle_shifts(list, items, key, None, true);
    lift.timing(0.0, SETTLE_MS, Easing::EaseOut);
}

/// 把这一行的高记下来；没变就不写（写了会触发新一轮布局）
fn report_height(list: List, index: ReadSignal<usize>, height: f32) {
    let at = index.get_untracked();
    let unchanged = list
        .heights
        .with_untracked(|heights| heights.get(at) == Some(&height));
    if !unchanged {
        list.heights.update(|heights| {
            if heights.len() <= at {
                heights.resize(at + 1, 0.0);
            }
            heights[at] = height;
        });
    }
}

/// 被拖的行（原位置 + 抬起量）的行心离哪一行的行心最近，就落到哪一行
fn target_index(heights: &[f32], from: usize, lift_by: f32) -> usize {
    if heights.get(from).is_none() {
        return from;
    }
    let centre_of = |row: usize| heights[..row].iter().sum::<f32>() + heights[row] / 2.0;
    let dragged_centre = centre_of(from) + lift_by;
    (0..heights.len())
        .min_by(|left, right| {
            let left_distance = (centre_of(*left) - dragged_centre).abs();
            let right_distance = (centre_of(*right) - dragged_centre).abs();
            // 两行一样近时取小号
            left_distance
                .total_cmp(&right_distance)
                .then(left.cmp(right))
        })
        .unwrap_or(from)
}

/// 第 `position` 行此刻该平移多少：被拖的行自己不平移（它跟着手指走），夹在起点与落点
/// 之间的行让出一个被拖行的高；没有拖动时全部回原位
fn shift_target(heights: &[f32], drag: Option<Drag>, position: usize) -> Option<f32> {
    let Some(drag) = drag else {
        return Some(0.0);
    };
    if position == drag.from {
        return None;
    }
    let dragged_height = *heights.get(drag.from)?;
    let between = if drag.to > drag.from {
        position > drag.from && position <= drag.to
    } else {
        position >= drag.to && position < drag.from
    };
    Some(if between {
        if drag.to > drag.from {
            -dragged_height
        } else {
            dragged_height
        }
    } else {
        0.0
    })
}

/// 一行从 `drag.from` 挪到 `drag.to`，它的原位置在清单里移动了这么多（向下为正）：
/// 中间让路的那些行的高之和
fn distance_moved(heights: &[f32], drag: Drag) -> f32 {
    let (skipped, taken) = if drag.to > drag.from {
        (drag.from + 1, drag.to + 1)
    } else {
        (drag.to, drag.from)
    };
    let span: f32 = heights
        .iter()
        .copied()
        .take(taken.min(heights.len()))
        .skip(skipped)
        .sum();
    if drag.to > drag.from { span } else { -span }
}

/// 给每一行下让位的命令：拖动中与打断时平移过去（动画），落位那一刻直接回原位
/// （清单同一帧换了顺序，动画反而会跳）
fn settle_shifts<T: Clone + PartialEq + 'static>(
    list: List,
    items: Signal<Vec<T>>,
    key: &dyn Fn(&T) -> String,
    drag: Option<Drag>,
    animated: bool,
) {
    let rows = items.with_untracked(Vec::clone);
    let heights = list.heights.with_untracked(Vec::clone);
    list.shifts.with(|shifts| {
        for (position, item) in rows.iter().enumerate() {
            let Some(target) = shift_target(&heights, drag, position) else {
                continue;
            };
            let Some(row) = shifts.get_mut(&key(item)) else {
                continue;
            };
            if row.commanded == target {
                continue;
            }
            row.commanded = target;
            if animated {
                row.value.timing(target, SHIFT_MS, Easing::EaseOut);
            } else {
                row.value.set(target);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 等高的行：抬过半行就落到下一行，抬过一行半落到再下一行；往上拖同理
    #[test]
    fn target_follows_the_lifted_centre() {
        let heights = [40.0, 40.0, 40.0, 40.0];
        assert_eq!(target_index(&heights, 0, 0.0), 0);
        assert_eq!(target_index(&heights, 0, 19.0), 0);
        assert_eq!(target_index(&heights, 0, 21.0), 1);
        assert_eq!(target_index(&heights, 0, 61.0), 2);
        assert_eq!(target_index(&heights, 0, 500.0), 3);
        assert_eq!(target_index(&heights, 3, -21.0), 2);
        assert_eq!(target_index(&heights, 2, -500.0), 0);
        assert_eq!(target_index(&heights, 9, 10.0), 9, "行号越界就留在原地");
    }

    /// 行高不齐：按各行的中线算，不按行数
    #[test]
    fn target_accounts_for_uneven_heights() {
        // 第二行是换过行的长路径，高一倍
        let heights = [40.0, 80.0, 40.0];
        // 换位线在两行中点：首行与第二行的中点离首行行心 30（等高的话是 40）
        assert_eq!(target_index(&heights, 0, 29.0), 0);
        assert_eq!(target_index(&heights, 0, 31.0), 1, "过了第二行的中线");
        assert_eq!(target_index(&heights, 0, 89.0), 1);
        assert_eq!(target_index(&heights, 0, 91.0), 2);
    }

    /// 让位：被拖的行自己不让；往下拖时途经的行上移，往上拖时下移；其余不动
    #[test]
    fn only_the_rows_in_between_shift() {
        let heights = [40.0, 60.0, 20.0, 20.0];
        let down = Some(Drag { from: 0, to: 2 });
        assert_eq!(shift_target(&heights, down, 0), None);
        assert_eq!(shift_target(&heights, down, 1), Some(-40.0));
        assert_eq!(shift_target(&heights, down, 2), Some(-40.0));
        assert_eq!(shift_target(&heights, down, 3), Some(0.0));

        let up = Some(Drag { from: 3, to: 1 });
        assert_eq!(shift_target(&heights, up, 3), None);
        assert_eq!(shift_target(&heights, up, 1), Some(20.0));
        assert_eq!(shift_target(&heights, up, 2), Some(20.0));
        assert_eq!(shift_target(&heights, up, 0), Some(0.0));

        assert_eq!(shift_target(&heights, None, 1), Some(0.0));
        assert_eq!(
            shift_target(&heights, None, 0),
            Some(0.0),
            "没有拖动时人人都回原位"
        );
    }

    /// 挪窝之后原位置移动的量 = 中间让路的行的高之和，方向跟着走
    #[test]
    fn distance_is_the_sum_of_the_rows_passed() {
        let heights = [40.0, 60.0, 20.0, 20.0];
        assert_eq!(distance_moved(&heights, Drag { from: 0, to: 2 }), 80.0);
        assert_eq!(distance_moved(&heights, Drag { from: 3, to: 1 }), -80.0);
        assert_eq!(distance_moved(&heights, Drag { from: 1, to: 1 }), 0.0);
    }
}
