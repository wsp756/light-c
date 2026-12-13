// ============================================================================
// 托盘悬浮「内存加速面板」
//
// 托盘单击弹出本窗口：列出占内存较高的进程，用户勾选后点「深度加速」释放。
// 与内存模块共用同一套后端命令（listProcesses / terminateProcesses / cleanMemory），
// 只是做成一个无边框、置顶、贴近托盘的紧凑形态，不用先打开主窗口。
//
// 安全边界与内存模块一致：系统关键进程 canTerminate=false，前端禁用勾选，
// 后端 terminateProcesses 还会二次校验，避免误结束系统进程导致蓝屏。
// ============================================================================

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { useTranslation } from 'react-i18next';
import { ChevronLeft, CircleHelp, Gauge, Loader2, Sparkles } from 'lucide-react';
import {
  cleanMemory,
  hideTrayPopup,
  listProcesses,
  terminateProcesses,
  type MemoryCleanOptions,
  type ProcessInfo,
} from '../api/commands';
import { formatSize } from '../utils/format';
import { processIdentity } from '../utils/appIcons';
import { useAppIcon, useAppIcons } from '../hooks/useAppIcons';

/** 进程列表里可提取真实图标的 exe 路径（批量预加载，减少 IPC 往返）。 */
function collectIconPaths(processes: ProcessInfo[]): string[] {
  return processes.map((p) => p.exePath).filter((p): p is string => Boolean(p));
}

const CLEAN_OPTIONS: MemoryCleanOptions = {
  emptyWorkingSets: true,
  flushModifiedList: false,
  purgeStandbyList: true,
  purgeLowPriorityStandby: false,
};

/** 最多展示的进程数，保持面板紧凑、一屏可操作。 */
const MAX_PROCESSES = 12;

/** 与截图一致的渐变内存条：绿 → 黄 → 红，未占用部分为灰色轨道。 */
function MemoryBar({ ratio }: { ratio: number }) {
  const width = Math.max(3, Math.min(100, ratio * 100));
  return (
    <div className="h-2 w-full overflow-hidden rounded-full bg-[var(--bg-hover)]">
      <div
        className="h-full rounded-full"
        style={{ width: `${width}%`, background: 'linear-gradient(90deg, #34d399 0%, #fbbf24 55%, #f87171 100%)' }}
      />
    </div>
  );
}

/**
 * 应用图标：优先显示从 exe 提取的真实图标，失败时降级为内置彩色方块 + 图形标识。
 * path 为空（系统进程取不到路径）时直接用内置图标。
 */
function AppIcon({ name, path, size = 'md' }: { name: string; path?: string; size?: 'md' | 'sm' }) {
  const realIcon = useAppIcon(path, 32);
  const identity = processIdentity(name);
  const boxSize = size === 'sm' ? 'h-6 w-6' : 'h-7 w-7';
  if (realIcon) {
    return <img src={realIcon} alt="" className={`${boxSize} shrink-0 rounded-lg object-contain`} aria-hidden="true" />;
  }
  return (
    <span
      className={`${boxSize} text-sm shrink-0 flex items-center justify-center rounded-lg text-white font-semibold leading-none`}
      style={{ backgroundColor: identity.color }}
      aria-hidden="true"
    >
      {identity.glyph}
    </span>
  );
}

export function TrayPopupApp() {
  const { t } = useTranslation('modules');
  const [processes, setProcesses] = useState<ProcessInfo[]>([]);
  /** 默认勾选「内存临时垃圾」，与截图一致。 */
  const [junkSelected, setJunkSelected] = useState(true);
  const [selectedPids, setSelectedPids] = useState<Set<number>>(new Set());
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<string | null>(null);
  const [loadError, setLoadError] = useState(false);
  /** 失焦自动收起的开关：窗口刚显示时先禁用，避免在聚焦稳定前被误关。 */
  const dismissArmedRef = useRef(false);

  useEffect(() => {
    const win = getCurrentWindow();
    // 面板显示后给 400ms 让聚焦稳定，再允许"点击外部自动收起"。
    const armTimer = window.setTimeout(() => { dismissArmedRef.current = true; }, 400);
    let disposed = false;
    let unlisten: (() => void) | undefined;

    void win.onFocusChanged(({ payload: focused }) => {
      if (!focused && dismissArmedRef.current && !disposed) {
        void hideTrayPopup().catch(() => undefined);
      }
    }).then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    }).catch(() => undefined);

    return () => {
      disposed = true;
      window.clearTimeout(armTimer);
      unlisten?.();
    };
  }, []);

  const refresh = useCallback(async () => {
    try {
      const all = await listProcesses();
      // 只展示可结束、且占用靠前的进程；系统保护项不展示，避免误导勾选。
      const useful = all
        .filter((p) => p.canTerminate && !p.isSelf && p.workingSet > 0)
        .slice(0, MAX_PROCESSES);
      setProcesses(useful);
      setLoadError(false);
    } catch {
      setLoadError(true);
    }
  }, []);

  useEffect(() => {
    void refresh();
    // 窗口重新获得焦点时刷新（托盘再次点击本窗口也会触发 focus）。
    window.addEventListener('focus', () => void refresh());
    return () => window.removeEventListener('focus', () => void refresh());
  }, [refresh]);

  const iconPaths = useMemo(() => collectIconPaths(processes), [processes]);
  useAppIcons(iconPaths, 32);

  const maxWorkingSet = useMemo(
    () => processes.reduce((max, p) => Math.max(max, p.workingSet), 0) || 1,
    [processes],
  );

  const togglePid = (pid: number) => {
    setResult(null);
    setSelectedPids((prev) => {
      const next = new Set(prev);
      if (next.has(pid)) next.delete(pid);
      else next.add(pid);
      return next;
    });
  };

  /** 勾选后点「深度加速」：结束选中进程 + 清理系统缓存，然后自动收起面板。 */
  const handleBoost = useCallback(async () => {
    if (selectedPids.size === 0 && !junkSelected) {
      setResult(t('trayPopup.noSelection'));
      return;
    }
    setBusy(true);
    setResult(null);
    try {
      let freed = 0;
      if (junkSelected) {
        const clean = await cleanMemory(CLEAN_OPTIONS);
        if (clean.executed && clean.isAdmin) freed += clean.freedBytes;
      }
      if (selectedPids.size > 0) {
        await terminateProcesses([...selectedPids]);
      }
      setResult(t('trayPopup.done', { size: formatSize(freed) }));
      await refresh();
      // 留一瞬让用户看到结果，再自动收起面板。
      window.setTimeout(() => void hideTrayPopup().catch(() => undefined), 900);
    } catch {
      setResult(t('trayPopup.failed'));
    } finally {
      setBusy(false);
    }
  }, [selectedPids, junkSelected, refresh, t]);

  return (
    <div className="h-full w-full rounded-2xl overflow-hidden flex flex-col bg-[var(--bg-elevated)] border border-[var(--border-color)] shadow-2xl">
      {/* 顶部：返回 + 标题 + 说明 */}
      <div className="flex items-center gap-2 px-3 py-3 border-b border-[var(--border-color)] shrink-0">
        <button
          onClick={() => void hideTrayPopup().catch(() => undefined)}
          className="p-1 rounded-lg text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-hover)] transition-colors"
          title={t('trayPopup.back')}
        >
          <ChevronLeft className="w-5 h-5" />
        </button>
        <h1 className="flex-1 min-w-0 text-sm font-semibold text-[var(--text-primary)] truncate">
          {t('trayPopup.title')}
        </h1>
        <span title={t('trayPopup.help')} className="text-[var(--text-muted)] cursor-help">
          <CircleHelp className="w-4 h-4" />
        </span>
      </div>

      {/* 进程列表 */}
      <div className="flex-1 min-h-0 overflow-y-auto px-3 py-2 space-y-1">
        <p className="px-1 py-1 text-[0.72rem] text-[var(--text-muted)] flex items-center gap-1.5">
          <Gauge className="w-3.5 h-3.5" />
          {t('trayPopup.hint')}
        </p>

        {/* 内存临时垃圾：代表系统缓存清理 */}
        <label className="flex items-center gap-3 rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] px-3 py-2.5 cursor-pointer hover:bg-[var(--bg-hover)] transition-colors">
          <input
            type="checkbox"
            checked={junkSelected}
            onChange={(e) => { setJunkSelected(e.currentTarget.checked); setResult(null); }}
            className="h-4 w-4 shrink-0 accent-[var(--brand-green)]"
          />
          <span className="h-7 w-7 shrink-0 flex items-center justify-center rounded-lg bg-[var(--brand-green)] text-white text-sm leading-none" aria-hidden="true">🧹</span>
          <div className="min-w-0 flex-1">
            <p className="text-sm text-[var(--text-primary)] truncate">{t('trayPopup.junk')}</p>
          </div>
        </label>

        {loadError && (
          <p className="px-1 py-2 text-xs text-[var(--color-danger)]">{t('trayPopup.loadFailed')}</p>
        )}
        {!loadError && processes.length === 0 && (
          <p className="px-1 py-6 text-center text-xs text-[var(--text-muted)]">{t('trayPopup.empty')}</p>
        )}

        {processes.map((proc) => (
          <label
            key={proc.pid}
            className="group flex items-center gap-3 rounded-xl border border-transparent px-3 py-2.5 hover:bg-[var(--bg-hover)] transition-colors cursor-pointer"
          >
            <input
              type="checkbox"
              checked={selectedPids.has(proc.pid)}
              onChange={() => togglePid(proc.pid)}
              className="h-4 w-4 shrink-0 accent-[var(--brand-green)]"
            />
            <AppIcon name={proc.name} path={proc.exePath} />
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1.5">
                <p
                  className="min-w-0 truncate text-sm text-[var(--text-primary)]"
                  title={`${processIdentity(proc.name).label} · ${proc.name} (PID ${proc.pid}) · ${t('trayPopup.hoverInfo', { memory: formatSize(proc.workingSet), cpu: proc.cpuPercent.toFixed(1) })}`}
                >
                  {processIdentity(proc.name).label}
                </p>
                {/* 悬停显示内存 / CPU：和截图一致，鼠标移到进程行即展示实时占用。 */}
                <span className="hidden shrink-0 whitespace-nowrap rounded-md bg-[var(--color-danger)]/10 px-1.5 py-0.5 text-[0.68rem] font-medium tabular-nums text-[var(--color-danger)] group-hover:inline-block">
                  {t('trayPopup.hoverInfo', {
                    memory: formatSize(proc.workingSet),
                    cpu: proc.cpuPercent > 0 && proc.cpuPercent < 0.1 ? '<0.1' : proc.cpuPercent.toFixed(1),
                  })}
                </span>
              </div>
              <div className="mt-1.5">
                <MemoryBar ratio={proc.workingSet / maxWorkingSet} />
              </div>
            </div>
          </label>
        ))}
      </div>

      {/* 底部：结果提示 + 深度加速 */}
      <div className="shrink-0 border-t border-[var(--border-color)] px-3 py-3 space-y-2">
        {result && <p className="text-center text-xs text-[var(--brand-green)]">{result}</p>}
        <button
          onClick={() => void handleBoost()}
          disabled={busy}
          className="w-full flex items-center justify-center gap-2 rounded-xl bg-[var(--brand-green)] py-3 text-sm font-semibold text-white hover:bg-[var(--brand-green-hover)] disabled:opacity-60 transition-colors"
        >
          {busy ? <Loader2 className="w-4 h-4 animate-spin" /> : <Sparkles className="w-4 h-4" />}
          {busy ? t('trayPopup.boosting') : t('trayPopup.boost')}
        </button>
      </div>
    </div>
  );
}

export default TrayPopupApp;
