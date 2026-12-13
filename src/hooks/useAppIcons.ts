// ============================================================================
// 真实应用图标加载 hook
//
// 把 exe/图标文件路径交给后端提取真实图标（data URL），带全局缓存：
// - 同一路径只提取一次，进程列表/软件列表频繁刷新不会重复 IPC。
// - 加载失败（取不到图标）时记录为空串，前端降级到内置 emoji / 首字母方块。
// - 支持批量预加载，一次 IPC 拿多个路径，减少往返。
// ============================================================================

import { useEffect, useState } from 'react';
import { getAppIcons } from '../api/commands';

/** 全局缓存：路径 -> data URL（空串 = 取不到图标，避免反复尝试）。 */
const iconCache = new Map<string, string>();
/** 正在进行的批量加载，合并同一批次的请求。 */
let pending = new Set<string>();
let flushTimer: ReturnType<typeof setTimeout> | null = null;
/** 订阅者：缓存更新时通知所有使用该 hook 的组件重新渲染。 */
const listeners = new Set<() => void>();

function notify(): void {
  listeners.forEach((fn) => fn());
}

/** 合并短时间内的路径请求为一次批量 IPC。 */
function request(paths: string[], size: number): void {
  const needed = paths.filter((p) => p && !iconCache.has(p) && !pending.has(p));
  if (needed.length === 0) return;
  needed.forEach((p) => pending.add(p));
  if (flushTimer) clearTimeout(flushTimer);
  flushTimer = setTimeout(() => {
    const batch = [...pending];
    pending = new Set();
    flushTimer = null;
    getAppIcons(batch, size)
      .then((result) => {
        batch.forEach((p) => iconCache.set(p, result[p] ?? ''));
        notify();
      })
      .catch(() => {
        // 提取失败同样写入空串，避免无限重试；界面降级到内置图标。
        batch.forEach((p) => iconCache.set(p, ''));
        notify();
      });
  }, 30);
}

/**
 * 加载单个真实图标。
 * @param path exe 或图标文件路径，空串时返回 undefined（调用方用内置图标兜底）。
 * @returns data URL 字符串；未加载完成返回 undefined；加载失败返回空串。
 */
export function useAppIcon(path: string | undefined, size = 32): string | undefined {
  const [, forceUpdate] = useState(0);

  useEffect(() => {
    if (!path || iconCache.has(path)) return;
    const listener = () => forceUpdate((v) => v + 1);
    listeners.add(listener);
    request([path], size);
    return () => { listeners.delete(listener); };
  }, [path, size]);

  if (!path) return undefined;
  return iconCache.get(path);
}

/** 批量预加载一组图标，组件订阅缓存更新即可自动拿到结果。 */
export function useAppIcons(paths: string[], size = 32): void {
  const [, forceUpdate] = useState(0);

  useEffect(() => {
    const listener = () => forceUpdate((v) => v + 1);
    listeners.add(listener);
    if (paths.length > 0) request(paths, size);
    return () => { listeners.delete(listener); };
  }, [paths.join('|'), size]); // eslint-disable-line react-hooks/exhaustive-deps
}
