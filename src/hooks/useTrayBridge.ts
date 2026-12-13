// ============================================================================
// 系统托盘桥接 Hook
//
// 职责：
// - 界面语言变化时同步给 Rust 托盘，让菜单与提示跟随语言。
// - 监听托盘左键清理的结果，用全局 Toast 反馈（窗口可见时也能看到结果）。
// 托盘提示本身由 Rust 侧维护，窗口隐藏到托盘后仍能看到释放结果。
// ============================================================================

import { useEffect } from 'react';
import { useTranslation } from 'react-i18next';
import { listen } from '@tauri-apps/api/event';

import { syncTrayLocale } from '../api/commands';
import type { MemoryCleanResult } from '../api/commands';
import { useToast } from '../components/Toast';
import { formatSize } from '../utils/format';

/** Rust 侧托盘清理完成时广播的事件名，需与 tray_monitor.rs 保持一致。 */
const TRAY_CLEAN_EVENT = 'tray-memory-cleaned';

export function useTrayBridge(): void {
  const { i18n } = useTranslation();
  const { t: moduleT } = useTranslation('modules');
  const { showToast } = useToast();

  // 语言变化时同步托盘菜单与提示文案；失败静默忽略，不影响界面语言本身。
  useEffect(() => {
    void syncTrayLocale(i18n.language).catch(() => undefined);
  }, [i18n.language]);

  // 托盘清理结果反馈。窗口已隐藏时看不到 Toast，但托盘 tooltip 会显示结果。
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;

    listen<MemoryCleanResult>(TRAY_CLEAN_EVENT, (event) => {
      if (disposed) return;
      const result = event.payload;
      if (!result.isAdmin || !result.executed) {
        showToast({
          type: 'warning',
          title: moduleT('memory.cleanFailed'),
          description: moduleT('memory.needAdmin'),
        });
        return;
      }
      showToast({
        type: 'success',
        title: moduleT('memory.cleanDone'),
        description: moduleT('memory.cleanDoneDesc', { size: formatSize(result.freedBytes) }),
      });
    }).then((off) => {
      if (disposed) {
        off();
        return;
      }
      unlisten = off;
    }).catch(() => undefined);

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [showToast, moduleT]);
}
