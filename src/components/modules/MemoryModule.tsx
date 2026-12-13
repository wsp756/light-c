// ============================================================================
// 内存管理模块
//
// 两块能力：
// 1. 系统内存快照 + 清理系统级缓存（GlobalMemoryStatusEx / NtSetSystemInformation）。
// 2. 进程列表：按内存占用排序，勾选后结束进程释放内存（参考任务管理器/手机加速）。
//    单击进程 = 选中切换，双击 = 立即释放该进程；系统关键进程禁止结束。
// ============================================================================

import { useCallback, useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  MemoryStick,
  RefreshCw,
  Search,
  ShieldAlert,
  Sparkles,
  Zap,
} from 'lucide-react';
import { AdminRequiredHint, useAdminPrivilege } from '../AdminRequiredHint';
import { EmptyState } from '../EmptyState';
import { useToast } from '../Toast';
import {
  cleanMemory,
  getMemorySnapshot,
  listProcesses,
  terminateProcesses,
  type MemoryCleanOptions,
  type MemoryCleanResult,
  type MemorySnapshot,
  type ProcessInfo,
} from '../../api/commands';
import { formatSize } from '../../utils/format';
import type { ModuleRenderProps } from './moduleProps';

const DEFAULT_OPTIONS: MemoryCleanOptions = {
  emptyWorkingSets: true,
  flushModifiedList: false,
  purgeStandbyList: true,
  purgeLowPriorityStandby: false,
};

/** 用量条：按百分比着色，超过 85% 用警示色。 */
function UsageBar({ percent }: { percent: number }) {
  const danger = percent >= 85;
  const warn = percent >= 60 && !danger;
  return (
    <div className="h-2 w-full overflow-hidden rounded-full bg-[var(--bg-hover)]">
      <div
        className={`h-full rounded-full transition-all ${danger ? 'bg-[var(--color-danger)]' : warn ? 'bg-[var(--color-warning)]' : 'bg-[var(--brand-green)]'}`}
        style={{ width: `${Math.min(100, Math.max(0, percent))}%` }}
      />
    </div>
  );
}

export function MemoryModule(_props: ModuleRenderProps) {
  const { t } = useTranslation('common');
  const { t: moduleT } = useTranslation('modules');
  const { showToast } = useToast();
  const isAdmin = useAdminPrivilege();

  const [snapshot, setSnapshot] = useState<MemorySnapshot | null>(null);
  const [options, setOptions] = useState<MemoryCleanOptions>(DEFAULT_OPTIONS);
  const [cleaning, setCleaning] = useState(false);
  const [lastResult, setLastResult] = useState<MemoryCleanResult | null>(null);
  const [error, setError] = useState<string | null>(null);

  // 进程列表
  const [processes, setProcesses] = useState<ProcessInfo[]>([]);
  const [selectedPids, setSelectedPids] = useState<Set<number>>(new Set());
  const [keyword, setKeyword] = useState('');
  const [releasing, setReleasing] = useState(false);
  const [showProcesses, setShowProcesses] = useState(false);
  const [expandedPid, setExpandedPid] = useState<number | null>(null);

  const refresh = useCallback(async () => {
    try {
      const data = await getMemorySnapshot();
      setSnapshot(data);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  useEffect(() => {
    void refresh();
    // 页面常驻时每 3 秒刷新一次快照，让占用百分比跟随系统变化。
    const timer = window.setInterval(() => void refresh(), 3000);
    return () => window.clearInterval(timer);
  }, [refresh]);

  const refreshProcesses = useCallback(async () => {
    try {
      setProcesses(await listProcesses());
    } catch (err) {
      showToast({ type: 'error', title: moduleT('memory.procLoadFailed'), description: String(err) });
    }
  }, [showToast, moduleT]);

  // 展开进程区时加载一次，并每 5 秒刷新（进程内存变化较快，但无需秒级）。
  useEffect(() => {
    if (!showProcesses) return;
    void refreshProcesses();
    const timer = window.setInterval(() => void refreshProcesses(), 5000);
    return () => window.clearInterval(timer);
  }, [showProcesses, refreshProcesses]);

  const handleClean = useCallback(async () => {
    setCleaning(true);
    setError(null);
    try {
      const result = await cleanMemory(options);
      setLastResult(result);
      await refresh();
      showToast({
        type: result.executed ? 'success' : 'warning',
        title: moduleT('memory.cleanDone'),
        description: moduleT('memory.cleanDoneDesc', { size: formatSize(result.freedBytes) }),
      });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      setError(message);
      showToast({ type: 'error', title: moduleT('memory.cleanFailed'), description: message });
    } finally {
      setCleaning(false);
    }
  }, [options, refresh, showToast, moduleT]);

  /** 结束选中的进程释放内存。 */
  const handleReleaseProcesses = useCallback(async (pids?: number[]) => {
    const targets = pids ?? Array.from(selectedPids);
    if (targets.length === 0) {
      showToast({ type: 'warning', title: moduleT('memory.procSelectFirst') });
      return;
    }
    setReleasing(true);
    try {
      const result = await terminateProcesses(targets);
      const freed = result.succeeded.length;
      showToast({
        type: freed > 0 ? 'success' : 'warning',
        title: moduleT('memory.procReleased', { count: freed }),
        description: result.skipped.length > 0
          ? moduleT('memory.procSkipped', { count: result.skipped.length })
          : result.failed.length > 0
            ? moduleT('memory.procFailed', { count: result.failed.length })
            : undefined,
      });
      setSelectedPids(prev => {
        const next = new Set(prev);
        targets.forEach(pid => next.delete(pid));
        return next;
      });
      await refreshProcesses();
      await refresh();
    } catch (err) {
      showToast({ type: 'error', title: moduleT('memory.procReleaseFailed'), description: String(err) });
    } finally {
      setReleasing(false);
    }
  }, [selectedPids, refreshProcesses, refresh, showToast, moduleT]);

  const toggleOption = (key: keyof MemoryCleanOptions) => {
    setOptions(prev => ({ ...prev, [key]: !prev[key] }));
  };

  const togglePid = (pid: number) => {
    setSelectedPids(prev => {
      const next = new Set(prev);
      if (next.has(pid)) next.delete(pid);
      else next.add(pid);
      return next;
    });
  };

  const optionRows: Array<{ key: keyof MemoryCleanOptions; labelKey: string; hintKey: string }> = [
    { key: 'emptyWorkingSets', labelKey: 'memory.optWorkingSet', hintKey: 'memory.optWorkingSetHint' },
    { key: 'flushModifiedList', labelKey: 'memory.optModified', hintKey: 'memory.optModifiedHint' },
    { key: 'purgeStandbyList', labelKey: 'memory.optStandby', hintKey: 'memory.optStandbyHint' },
    { key: 'purgeLowPriorityStandby', labelKey: 'memory.optLowPriority', hintKey: 'memory.optLowPriorityHint' },
  ];

  const filteredProcesses = useMemo(() => {
    const needle = keyword.trim().toLowerCase();
    const list = needle
      ? processes.filter(p => p.name.toLowerCase().includes(needle))
      : processes;
    return list;
  }, [processes, keyword]);

  const maxWorkingSet = useMemo(
    () => Math.max(1, ...processes.map(p => p.workingSet)),
    [processes],
  );

  return (
    <div className="flex flex-col gap-4">
      <AdminRequiredHint />

      {error && (
        <div className="flex items-center gap-2 rounded-xl border border-[var(--color-danger)]/30 bg-[var(--color-danger)]/10 px-4 py-3 text-sm text-[var(--color-danger)]">
          <AlertTriangle className="h-4 w-4 shrink-0" />
          <span>{error}</span>
        </div>
      )}

      {!snapshot ? (
        <EmptyState icon={MemoryStick} title={moduleT('memory.loading')} description={moduleT('memory.loadingDesc')} />
      ) : (
        <>
          <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
            <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-2 text-sm font-semibold text-[var(--text-primary)]">
                  <MemoryStick className="h-4 w-4 text-[var(--brand-green)]" />
                  {moduleT('memory.physical')}
                </div>
                <span className="text-lg font-bold text-[var(--text-primary)]">{snapshot.physicalLoadPercent}%</span>
              </div>
              <div className="mt-3"><UsageBar percent={snapshot.physicalLoadPercent} /></div>
              <div className="mt-3 flex justify-between text-xs text-[var(--text-muted)]">
                <span>{moduleT('memory.available')} {formatSize(snapshot.availablePhysical)}</span>
                <span>{moduleT('memory.total')} {formatSize(snapshot.totalPhysical)}</span>
              </div>
            </div>

            <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-2 text-sm font-semibold text-[var(--text-primary)]">
                  <Activity className="h-4 w-4 text-[var(--brand-green)]" />
                  {moduleT('memory.commit')}
                </div>
                <span className="text-lg font-bold text-[var(--text-primary)]">{snapshot.commitLoadPercent}%</span>
              </div>
              <div className="mt-3"><UsageBar percent={snapshot.commitLoadPercent} /></div>
              <div className="mt-3 flex justify-between text-xs text-[var(--text-muted)]">
                <span>{moduleT('memory.available')} {formatSize(snapshot.availableCommit)}</span>
                <span>{moduleT('memory.total')} {formatSize(snapshot.totalCommit)}</span>
              </div>
            </div>
          </div>

          {/* 进程列表：勾选释放内存 */}
          <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <button
                type="button"
                onClick={() => setShowProcesses(v => !v)}
                className="flex items-center gap-2 text-sm font-semibold text-[var(--text-primary)]"
              >
                {showProcesses ? <ChevronDown className="h-4 w-4" /> : <ChevronRight className="h-4 w-4" />}
                <Zap className="h-4 w-4 text-[var(--brand-green)]" />
                {moduleT('memory.procTitle')}
              </button>
              <span className="text-xs text-[var(--text-muted)]">{moduleT('memory.procCount', { count: processes.length })}</span>
            </div>

            {showProcesses && (
              <div className="mt-3">
                <p className="mb-3 text-xs text-[var(--text-muted)]">{moduleT('memory.procDesc')}</p>
                <div className="mb-3 flex flex-wrap items-center gap-2">
                  <div className="flex min-w-40 flex-1 items-center gap-2 rounded-md border border-[var(--border-color)] px-2.5 py-1.5">
                    <Search className="h-3.5 w-3.5 text-[var(--text-muted)]" />
                    <input
                      className="w-full bg-transparent text-sm text-[var(--text-primary)] outline-none"
                      placeholder={moduleT('memory.procSearch')}
                      value={keyword}
                      onChange={e => setKeyword(e.target.value)}
                    />
                  </div>
                  <button
                    type="button"
                    onClick={() => void refreshProcesses()}
                    className="flex items-center gap-1 rounded-md border border-[var(--border-color)] px-2.5 py-1.5 text-xs text-[var(--text-secondary)]"
                  >
                    <RefreshCw className="h-3.5 w-3.5" />{t('refresh')}
                  </button>
                  <button
                    type="button"
                    onClick={() => setSelectedPids(new Set(filteredProcesses.filter(p => p.canTerminate).map(p => p.pid)))}
                    className="rounded-md border border-[var(--border-color)] px-2.5 py-1.5 text-xs text-[var(--text-secondary)]"
                  >
                    {t('selectAll')}
                  </button>
                </div>

                {filteredProcesses.length === 0 ? (
                  <EmptyState icon={MemoryStick} title={moduleT('memory.procEmpty')} compact />
                ) : (
                  <div className="max-h-96 overflow-auto rounded-lg border border-[var(--border-color)]">
                    {filteredProcesses.map(proc => {
                      const pct = Math.round((proc.workingSet / maxWorkingSet) * 100);
                      const selected = selectedPids.has(proc.pid);
                      return (
                        <div
                          key={proc.pid}
                          className={`flex items-center gap-3 border-b border-[var(--border-color)] px-3 py-2 last:border-0 ${proc.canTerminate ? 'cursor-pointer hover:bg-[var(--bg-hover)]' : 'opacity-60'}`}
                          onClick={() => {
                            if (proc.canTerminate) togglePid(proc.pid);
                            setExpandedPid(expandedPid === proc.pid ? null : proc.pid);
                          }}
                          onDoubleClick={() => {
                            if (proc.canTerminate) void handleReleaseProcesses([proc.pid]);
                          }}
                          title={moduleT('memory.procHint')}
                        >
                          <input
                            type="checkbox"
                            checked={selected}
                            disabled={!proc.canTerminate}
                            onChange={() => togglePid(proc.pid)}
                            onClick={e => e.stopPropagation()}
                            className="h-4 w-4 shrink-0 accent-[var(--brand-green)]"
                          />
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-1.5">
                              <span className="truncate text-sm text-[var(--text-primary)]">{proc.name}</span>
                              {!proc.canTerminate && (
                                <span title={moduleT('memory.procProtected')} className="inline-flex shrink-0">
                                  <ShieldAlert className="h-3.5 w-3.5 text-[var(--color-warning)]" />
                                </span>
                              )}
                              {expandedPid === proc.pid && (
                                <span className="shrink-0 font-mono text-[0.7rem] text-[var(--text-muted)]">PID {proc.pid}</span>
                              )}
                            </div>
                            <div className="mt-1 flex items-center gap-2">
                              <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-[var(--bg-hover)]">
                                <div
                                  className={`h-full rounded-full ${pct >= 85 ? 'bg-[var(--color-danger)]' : pct >= 60 ? 'bg-[var(--color-warning)]' : 'bg-[var(--brand-green)]'}`}
                                  style={{ width: `${pct}%` }}
                                />
                              </div>
                              <span className="w-20 shrink-0 text-right text-xs tabular-nums text-[var(--text-secondary)]">
                                {formatSize(proc.workingSet)}
                              </span>
                            </div>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}

                <div className="mt-3 flex flex-wrap items-center gap-3">
                  <button
                    type="button"
                    disabled={releasing || selectedPids.size === 0}
                    onClick={() => void handleReleaseProcesses()}
                    className="inline-flex items-center gap-2 rounded-lg bg-[var(--brand-green)] px-4 py-2 text-sm font-medium text-white hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    {releasing ? <RefreshCw className="h-4 w-4 animate-spin" /> : <Zap className="h-4 w-4" />}
                    {moduleT('memory.procRelease', { count: selectedPids.size })}
                  </button>
                  <span className="text-xs text-[var(--text-muted)]">{moduleT('memory.procDesc2')}</span>
                </div>
              </div>
            )}
          </div>

          <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
            <h3 className="text-sm font-semibold text-[var(--text-primary)]">{moduleT('memory.cleanScope')}</h3>
            <p className="mt-1 text-xs text-[var(--text-muted)]">{moduleT('memory.cleanScopeDesc')}</p>
            <div className="mt-4 grid grid-cols-1 gap-2 md:grid-cols-2">
              {optionRows.map(row => (
                <label key={row.key} className="flex cursor-pointer items-start gap-3 rounded-lg border border-[var(--border-color)] p-3 hover:bg-[var(--bg-hover)]">
                  <input
                    type="checkbox"
                    checked={options[row.key]}
                    onChange={() => toggleOption(row.key)}
                    className="mt-0.5 h-4 w-4 accent-[var(--brand-green)]"
                  />
                  <span>
                    <span className="block text-sm font-medium text-[var(--text-primary)]">{moduleT(row.labelKey)}</span>
                    <span className="mt-0.5 block text-xs text-[var(--text-muted)]">{moduleT(row.hintKey)}</span>
                  </span>
                </label>
              ))}
            </div>

            {!isAdmin && (
              <p className="mt-4 flex items-center gap-1.5 text-xs text-[var(--color-warning)]">
                <AlertTriangle className="h-3.5 w-3.5" />
                {moduleT('memory.needAdmin')}
              </p>
            )}

            <div className="mt-5 flex flex-wrap items-center gap-3">
              <button
                type="button"
                disabled={cleaning || !isAdmin}
                onClick={() => void handleClean()}
                className="inline-flex items-center gap-2 rounded-lg bg-[var(--brand-green)] px-4 py-2 text-sm font-medium text-white hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
              >
                {cleaning ? <RefreshCw className="h-4 w-4 animate-spin" /> : <Sparkles className="h-4 w-4" />}
                {cleaning ? moduleT('memory.cleaning') : moduleT('memory.cleanNow')}
              </button>
              <button
                type="button"
                onClick={() => void refresh()}
                className="inline-flex items-center gap-2 rounded-lg border border-[var(--border-color)] px-4 py-2 text-sm text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
              >
                <RefreshCw className="h-4 w-4" />
                {t('refresh')}
              </button>
              {lastResult && (
                <span className="flex items-center gap-1.5 text-sm text-[var(--brand-green)]">
                  <CheckCircle2 className="h-4 w-4" />
                  {moduleT('memory.lastFreed', { size: formatSize(lastResult.freedBytes) })}
                </span>
              )}
            </div>
          </div>
        </>
      )}
    </div>
  );
}
