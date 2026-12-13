// ============================================================================
// 自定义标题栏组件
// ============================================================================

import { useState, useEffect, useRef, useCallback } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { exit } from '@tauri-apps/plugin-process';
import { Copy, LogOut, Minus, Square, X, Settings } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { useSettings, type CloseWindowAction } from '../contexts';
import { createPortal } from 'react-dom';

interface TitleBarProps {
  onSettingsClick: () => void;
}

const DRAG_START_THRESHOLD = 4;

export function TitleBar({ onSettingsClick }: TitleBarProps) {
  const { t } = useTranslation('ui');
  const { t: commonT } = useTranslation('common');
  const { t: settingsT } = useTranslation('settings');
  const { settings } = useSettings();
  const [isMaximized, setIsMaximized] = useState(false);
  /** 是否显示「最小化到托盘 / 退出应用」的关闭询问面板。 */
  const [showCloseAsk, setShowCloseAsk] = useState(false);
  const dragStartRef = useRef<{ x: number; y: number } | null>(null);
  const appWindowRef = useRef(getCurrentWindow());
  const appWindow = appWindowRef.current;
  /** 关闭策略用 ref 读取，避免 onCloseRequested 监听器因设置变化反复重注册。 */
  const closeActionRef = useRef<CloseWindowAction>(settings.closeWindowAction);
  closeActionRef.current = settings.closeWindowAction;

  const refreshMaximizedState = useCallback(() => {
    appWindow.isMaximized().then(setIsMaximized).catch((err) => {
      console.error('同步窗口最大化状态失败:', err);
    });
  }, [appWindow]);

  useEffect(() => {
    // 初始化时检查窗口状态
    refreshMaximizedState();

    const unlisteners: Array<() => void> = [];
    let disposed = false;

    Promise.all([
      appWindow.onResized(refreshMaximizedState),
      appWindow.onMoved(refreshMaximizedState),
      appWindow.onScaleChanged(refreshMaximizedState),
      appWindow.onFocusChanged(refreshMaximizedState),
    ]).then((items) => {
      if (disposed) {
        items.forEach((unlisten) => unlisten());
        return;
      }
      unlisteners.push(...items);
    }).catch((err) => {
      console.error('监听窗口状态失败:', err);
    });

    return () => {
      disposed = true;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, [appWindow, refreshMaximizedState]);

  // 最小化 = 收进系统托盘：程序继续运行，托盘图标持续显示内存占用，点击即可清理。
  // 若隐藏失败则退回普通最小化，避免用户点了没反应。
  const handleMinimize = async () => {
    try {
      await appWindow.hide();
    } catch {
      await appWindow.minimize();
    }
  };
  
  const handleMaximize = async () => {
    const maximized = await appWindow.isMaximized();
    if (maximized) {
      await appWindow.unmaximize();
      setIsMaximized(false);
    } else {
      await appWindow.maximize();
      setIsMaximized(true);
    }
  };

  /**
   * 按设置在三种关闭行为间分派。
   * 注意：这里不调用 appWindow.close()——否则会再次触发 onCloseRequested 形成循环；
   * 退出走 process 插件的 exit(0)，最小化走 hide()。
   */
  const applyCloseAction = useCallback(async (action: CloseWindowAction) => {
    if (action === 'minimize') {
      await appWindow.hide();
      return;
    }
    if (action === 'exit') {
      await exit(0);
      return;
    }
    setShowCloseAsk(true);
  }, [appWindow]);

  // 系统级关闭（Alt+F4 / 任务栏右键关闭）也要遵循同一策略。
  // 拦截默认关闭，改为按设置分派；监听器只注册一次，策略从 ref 取最新值。
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    appWindow.onCloseRequested((event) => {
      event.preventDefault();
      void applyCloseAction(closeActionRef.current);
    }).then((off) => {
      if (disposed) off();
      else unlisten = off;
    }).catch((err) => {
      console.error('监听窗口关闭请求失败:', err);
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [appWindow, applyCloseAction]);

  const handleClose = () => void applyCloseAction(closeActionRef.current);

  const isWindowControl = (target: EventTarget | null) => {
    return target instanceof HTMLElement && Boolean(target.closest('[data-window-control]'));
  };

  const handleTitleBarMouseDown = (event: React.MouseEvent<HTMLDivElement>) => {
    if (event.button !== 0 || event.detail > 1 || isWindowControl(event.target)) return;
    // Windows 多显示器 DPI 不一致时，最大化窗口直接 startDragging 容易触发错误还原坐标。
    if (isMaximized) return;
    dragStartRef.current = { x: event.clientX, y: event.clientY };
  };

  const handleTitleBarMouseMove = (event: React.MouseEvent<HTMLDivElement>) => {
    const dragStart = dragStartRef.current;
    if (!dragStart) return;

    const distanceX = Math.abs(event.clientX - dragStart.x);
    const distanceY = Math.abs(event.clientY - dragStart.y);
    if (distanceX < DRAG_START_THRESHOLD && distanceY < DRAG_START_THRESHOLD) return;

    dragStartRef.current = null;
    appWindow.startDragging().catch((err) => {
      console.error('拖动窗口失败:', err);
    });
  };

  const handleTitleBarMouseUp = () => {
    dragStartRef.current = null;
  };

  const handleTitleBarDoubleClick = (event: React.MouseEvent<HTMLDivElement>) => {
    if (isWindowControl(event.target)) return;
    event.preventDefault();
    dragStartRef.current = null;
    handleMaximize();
  };

  return (
    <>
    <div 
      className="h-10 glass-chrome glass-header-top bg-[var(--bg-card)] border-b border-[var(--border-color)] flex items-center justify-between shrink-0 select-none"
      onDoubleClick={handleTitleBarDoubleClick}
      onMouseDown={handleTitleBarMouseDown}
      onMouseMove={handleTitleBarMouseMove}
      onMouseLeave={handleTitleBarMouseUp}
      onMouseUp={handleTitleBarMouseUp}
    >
      {/* 左侧：应用图标和标题 - 使用主文字色 */}
      <div className="flex items-center gap-2 px-3 h-full flex-1">
        {/* 用项目真实 logo。之前是「绿底 + C: 文字 + rounded-lg」拼出来的近似品，
            圆角 33%（8/24）和 logo 自身的 18.75%（rx 96/512）对不上，看起来比真 logo 圆。
            logo 自带底色和圆角，这里只控制尺寸。 */}
        <img src="/logo.svg" alt="" aria-hidden="true" className="h-6 w-6 shrink-0 object-contain" />
        <span className="text-sm font-semibold text-[var(--text-primary)]">LightC</span>
      </div>

      {/* 右侧：设置 + 窗口控制按钮 - 极简风格 */}
      <div className="flex items-center h-full">
        {/* 设置按钮 - Ghost 风格 */}
        <button
          data-window-control
          data-titlebar-control
          onClick={onSettingsClick}
          className="h-full px-3 flex items-center justify-center text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-hover)] transition-colors"
          title={t('windowSettings')}
        >
          <Settings className="w-4 h-4" />
        </button>

        {/* 分隔线 */}
        <div className="w-px h-4 bg-[var(--border-color)] mx-1" />

        {/* 最小化 */}
        <button
          data-window-control
          data-titlebar-control
          onClick={handleMinimize}
          className="h-full px-3 flex items-center justify-center text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-hover)] transition-colors"
          title={t('windowMinimizeTrayHint')}
        >
          <Minus className="w-4 h-4" />
        </button>

        {/* 最大化/还原 */}
        <button
          data-window-control
          data-titlebar-control
          onClick={handleMaximize}
          className="h-full px-3 flex items-center justify-center text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-hover)] transition-colors"
          title={isMaximized ? t('windowRestore') : t('windowMaximize')}
        >
          {/* 最大化后显示叠框图标，符合 Windows「还原窗口」的视觉习惯。 */}
          {isMaximized ? <Copy className="w-3.5 h-3.5" /> : <Square className="w-3.5 h-3.5" />}
        </button>

        {/* 关闭 */}
        <button
          data-window-control
          data-titlebar-control
          onClick={handleClose}
          className="h-full px-3 flex items-center justify-center text-[var(--text-muted)] hover:bg-[var(--color-danger)] hover:text-white transition-colors"
          title={commonT('close')}
        >
          <X className="w-4 h-4" />
        </button>
      </div>
    </div>

    {/* 关闭询问面板：每次询问模式下点关闭时弹出，三选一 */}
    {showCloseAsk && createPortal(
      <div className="fixed inset-0 z-[10060] flex items-center justify-center">
        <div
          className="absolute inset-0 bg-black/50 backdrop-blur-sm"
          onClick={() => setShowCloseAsk(false)}
        />
        <div className="relative glass-dialog bg-[var(--bg-elevated)] rounded-2xl border border-[var(--border-default)] shadow-2xl w-[26em] max-w-[calc(100vw-2em)] p-6">
          <h3 className="text-base font-semibold text-[var(--text-primary)]">{settingsT('closeAsk.title')}</h3>
          <p className="mt-2 text-xs text-[var(--text-muted)]">{settingsT('closeAsk.desc')}</p>
          <div className="mt-5 space-y-2">
            <button
              onClick={() => { setShowCloseAsk(false); void appWindow.hide(); }}
              className="w-full flex items-center gap-3 rounded-xl border border-[var(--border-color)] px-4 py-3 text-left text-sm text-[var(--text-primary)] hover:bg-[var(--bg-hover)] transition-colors"
            >
              <Minus className="w-4 h-4 text-[var(--brand-green)]" />
              {settingsT('windowClose.minimize')}
            </button>
            <button
              onClick={() => { setShowCloseAsk(false); void exit(0); }}
              className="w-full flex items-center gap-3 rounded-xl border border-[var(--color-danger)]/40 px-4 py-3 text-left text-sm text-[var(--color-danger)] hover:bg-[var(--color-danger)]/10 transition-colors"
            >
              <LogOut className="w-4 h-4" />
              {settingsT('windowClose.exit')}
            </button>
          </div>
          <button
            onClick={() => setShowCloseAsk(false)}
            className="mt-4 w-full py-2 text-xs text-[var(--text-muted)] hover:text-[var(--text-primary)] transition-colors"
          >
            {commonT('cancel')}
          </button>
        </div>
      </div>,
      document.body,
    )}
    </>
  );
}
