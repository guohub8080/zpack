import {
  closestCenter,
  defaultDropAnimationSideEffects,
  DndContext,
  DragOverlay,
  KeyboardSensor,
  MeasuringStrategy,
  PointerSensor,
  useSensor,
  useSensors,
  type DragCancelEvent,
  type DragEndEvent,
  type DragStartEvent,
  type DraggableAttributes,
  type DropAnimation,
  type PointerSensorOptions,
} from "@dnd-kit/core";
import type { SyntheticListenerMap } from "@dnd-kit/core/dist/hooks/utilities";
import { restrictToVerticalAxis, restrictToWindowEdges } from "@dnd-kit/modifiers";
import {
  SortableContext,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { GripVertical } from "lucide-react";
import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";
import { cn } from "@/lib/cn";
import { isBrowser, isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

/** 拖拽激活最小位移（px），避免轻点行内交互时误触发拖拽 */
const POINTER_ACTIVATION_DISTANCE_PX = 4;

/** 兄弟行让位过渡曲线：贴近 shadcn / Linear 的顺滑 ease-out */
const SORTABLE_TRANSITION = {
  duration: 220,
  easing: "cubic-bezier(0.25, 1, 0.5, 1)",
};

/** 松手落位过渡：浮层卡片平滑归位到目标槽，不生硬瞬移 */
const DROP_ANIMATION: DropAnimation = {
  duration: 200,
  easing: "cubic-bezier(0.22, 1, 0.36, 1)",
  sideEffects: defaultDropAnimationSideEffects({
    styles: {
      active: {
        opacity: "0.35",
      },
    },
  }),
};

/** 动态实时测量配置：不同高度的行混排时也能精准让位、不跳动 */
const MEASURING_CONFIG = {
  droppable: {
    strategy: MeasuringStrategy.Always,
  },
};

/** 纵向列表约束：锁定纵向轨道且不拖出窗口可视区 */
const VERTICAL_MODIFIERS = [restrictToVerticalAxis, restrictToWindowEdges];

/** 点击这些交互元素时不启动行拖拽（除非显式点在拖拽把手上） */
const INTERACTIVE_TARGET_SELECTOR =
  "[data-no-drag='true'], button, input, textarea, select, option, a, [contenteditable='true']";

function shouldIgnorePointerTarget(target: HTMLElement | null): boolean {
  if (!target) {
    return false;
  }
  if (target.closest("[data-drag-handle='true']")) {
    return false;
  }
  return Boolean(target.closest(INTERACTIVE_TARGET_SELECTOR));
}

/**
 * 面向桌面 WebView 的智能 PointerSensor：
 * - 基于 Pointer Events，完全绕开 Tauri 2 `dragDropEnabled: true` 对 HTML5 原生拖拽的拦截；
 * - 整行按住即可拖，但点到复选框、箭头按钮、删除徽章或输入框时绝不误触拖拽。
 */
class SmartPointerSensor extends PointerSensor {
  static activators = [
    {
      eventName: "onPointerDown" as const,
      handler: (
        { nativeEvent: event }: ReactPointerEvent,
        { onActivation }: PointerSensorOptions,
      ) => {
        if (!event.isPrimary || event.button !== 0) {
          return false;
        }
        const target = event.target as HTMLElement | null;
        if (shouldIgnorePointerTarget(target)) {
          return false;
        }
        onActivation?.({ event });
        return true;
      },
    },
  ];
}

interface SortableItemContextValue {
  attributes: DraggableAttributes;
  listeners: SyntheticListenerMap | undefined;
  setActivatorNodeRef: (element: HTMLElement | null) => void;
  isDragging: boolean;
  disabled: boolean;
  asHandle: boolean;
}

const SortableItemContext = createContext<SortableItemContextValue | null>(null);

interface SortableListContextValue {
  activeId: string | null;
  justDraggedRef: React.MutableRefObject<boolean>;
}

const SortableListContext = createContext<SortableListContextValue | null>(null);

export interface SortableListProps<TId extends string = string> {
  /** 参与拖拽排序的有序唯一 ID 列表 */
  items: readonly TId[];
  /** 拖拽松手且顺位变化时回调（旧下标 → 新下标） */
  onReorder: (fromIndex: number, toIndex: number) => void;
  /** 渲染悬浮跟手卡片（通过 Portal 挂载到 body，避免被卡片 overflow-hidden 裁切） */
  renderOverlay?: (activeId: TId) => ReactNode;
  /** 是否禁用整个列表的拖拽 */
  disabled?: boolean;
  /** 悬浮层附加样式 */
  overlayClassName?: string;
  children: ReactNode;
}

/**
 * shadcn 风格纵向拖拽排序容器（基于 `@dnd-kit/core` + `@dnd-kit/sortable`）：
 * - 平滑兄弟行位移过渡 + 浮层投影跟手 + 释放平滑归位动画；
 * - 完整支持 Pointer Events（兼容 Tauri WebView2）与键盘方向键无障碍调序。
 */
export function SortableList<TId extends string = string>({
  items,
  onReorder,
  renderOverlay,
  disabled = false,
  overlayClassName,
  children,
}: SortableListProps<TId>) {
  const [activeId, setActiveId] = useState<TId | null>(null);
  const justDraggedRef = useRef(false);
  const prevBodyCursorRef = useRef<string | null>(null);

  const sensors = useSensors(
    useSensor(SmartPointerSensor, {
      activationConstraint: {
        distance: POINTER_ACTIVATION_DISTANCE_PX,
      },
    }),
    useSensor(KeyboardSensor, {
      coordinateGetter: sortableKeyboardCoordinates,
    }),
  );

  const restoreBodyCursor = () => {
    if (!isNull(prevBodyCursorRef.current)) {
      document.body.style.cursor = prevBodyCursorRef.current;
      prevBodyCursorRef.current = null;
    }
  };

  useEffect(() => {
    return () => {
      restoreBodyCursor();
    };
  }, []);

  const markDragEnded = () => {
    restoreBodyCursor();
    setActiveId(null);
    justDraggedRef.current = true;
    window.setTimeout(() => {
      justDraggedRef.current = false;
    }, 60);
  };

  const handleDragStart = (event: DragStartEvent) => {
    if (disabled) {
      return;
    }
    prevBodyCursorRef.current = document.body.style.cursor;
    document.body.style.cursor = "grabbing";
    setActiveId(String(event.active.id) as TId);
  };

  const handleDragEnd = (event: DragEndEvent) => {
    const { active, over } = event;
    markDragEnded();
    if (!over || active.id === over.id) {
      return;
    }
    const oldIndex = items.indexOf(String(active.id) as TId);
    const newIndex = items.indexOf(String(over.id) as TId);
    if (oldIndex >= 0 && newIndex >= 0 && oldIndex !== newIndex) {
      onReorder(oldIndex, newIndex);
    }
  };

  const handleDragCancel = (_event: DragCancelEvent) => {
    markDragEnded();
  };

  const listContext = useMemo<SortableListContextValue>(
    () => ({ activeId, justDraggedRef }),
    [activeId],
  );

  const mutableItems = useMemo(() => [...items], [items]);

  return (
    <SortableListContext.Provider value={listContext}>
      <DndContext
        sensors={sensors}
        collisionDetection={closestCenter}
        measuring={MEASURING_CONFIG}
        modifiers={VERTICAL_MODIFIERS}
        onDragStart={handleDragStart}
        onDragEnd={handleDragEnd}
        onDragCancel={handleDragCancel}
      >
        <SortableContext
          items={mutableItems}
          strategy={verticalListSortingStrategy}
          disabled={disabled}
        >
          {children}
        </SortableContext>

        {renderOverlay &&
          isBrowser() &&
          createPortal(
            <DragOverlay dropAnimation={DROP_ANIMATION} adjustScale={false} zIndex={60}>
              {!isNull(activeId) ? (
                <div
                  className={cn(
                    "cursor-grabbing overflow-hidden rounded-xl border border-[var(--primary)]/35 bg-[var(--surface)] shadow-[0_14px_34px_rgba(15,23,42,0.16),0_3px_8px_rgba(15,23,42,0.08)] ring-1 ring-[var(--primary)]/15",
                    overlayClassName,
                  )}
                >
                  {renderOverlay(activeId)}
                </div>
              ) : null}
            </DragOverlay>,
            document.body,
          )}
      </DndContext>
    </SortableListContext.Provider>
  );
}

export interface SortableItemProps {
  /** 与 `SortableList.items` 对应的唯一标识 */
  id: string;
  /** 单独禁用该项的拖拽能力 */
  disabled?: boolean;
  /** 语义容器标签，默认 `div` */
  as?: "div" | "li";
  /** 是否整行作为拖拽把手（默认 `true`，按钮/复选框自动放行） */
  asHandle?: boolean;
  className?: string;
  /** 原位占位槽在被拖起时的附加样式 */
  draggingClassName?: string;
  children: ReactNode;
}

/** 单个可拖拽排序条目：自带平滑 transform 让位动画与拖拽占位反馈 */
export function SortableItem({
  id,
  disabled = false,
  as = "div",
  asHandle = true,
  className,
  draggingClassName,
  children,
}: SortableItemProps) {
  const listContext = useContext(SortableListContext);
  const {
    attributes,
    listeners,
    setNodeRef,
    setActivatorNodeRef,
    transform,
    transition,
    isDragging,
  } = useSortable({
    id,
    disabled,
    transition: SORTABLE_TRANSITION,
  });

  const style: CSSProperties = {
    transform: CSS.Translate.toString(transform),
    transition,
    zIndex: isDragging ? 0 : undefined,
  };

  const contextValue = useMemo<SortableItemContextValue>(
    () => ({
      attributes,
      listeners,
      setActivatorNodeRef,
      isDragging,
      disabled,
      asHandle,
    }),
    [attributes, listeners, setActivatorNodeRef, isDragging, disabled, asHandle],
  );

  const handleClickCapture = (event: React.MouseEvent) => {
    if (listContext?.justDraggedRef.current) {
      event.preventDefault();
      event.stopPropagation();
    }
  };

  const sharedProps = {
    ref: setNodeRef,
    style,
    onClickCapture: handleClickCapture,
    ...(asHandle && !disabled ? { ...attributes, ...listeners } : {}),
    className: cn(
      "relative outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[var(--primary)]/50",
      asHandle && !disabled && "cursor-grab select-none touch-none active:cursor-grabbing",
      isDragging && (defaultTo(draggingClassName, "opacity-30 bg-[var(--surface-hover)]/65")),
      className,
    ),
  };

  const Tag = as;
  return (
    <SortableItemContext.Provider value={contextValue}>
      <Tag {...sharedProps}>{children}</Tag>
    </SortableItemContext.Provider>
  );
}

export interface SortableDragHandleProps {
  className?: string;
  ariaLabel?: string;
  children?: ReactNode;
}

/** 拖拽把手（当 `SortableItem` 的 `asHandle={false}` 时绑定激活器，整行拖拽时作为视觉抓手） */
export function SortableDragHandle({
  className,
  ariaLabel = "拖拽排序",
  children,
}: SortableDragHandleProps) {
  const item = useContext(SortableItemContext);
  const bindHandle = !isNull(item) && !item.asHandle && !item.disabled;

  return (
    <span
      ref={bindHandle ? item.setActivatorNodeRef : undefined}
      data-drag-handle="true"
      aria-label={ariaLabel}
      {...(bindHandle ? { ...item.attributes, ...item.listeners } : {})}
      className={cn(
        "inline-flex shrink-0 items-center justify-center text-[var(--muted-foreground)]/55 transition-colors group-hover:text-[var(--muted-foreground)]",
        !item?.disabled && "cursor-grab touch-none active:cursor-grabbing",
        className,
      )}
    >
      {defaultTo(children, <GripVertical className="h-3.5 w-3.5" aria-hidden="true" />)}
    </span>
  );
}
