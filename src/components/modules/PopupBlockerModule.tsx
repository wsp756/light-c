// ============================================================================
// 弹窗拦截模块
//
// 不注入 DLL、不装驱动：后端用 EnumWindows 枚举顶层窗口，按规则匹配标题或类名，
// 命中后发 WM_CLOSE。规则存数据目录，随便携版迁移。本模块自包含状态。
//
// 智能扫描：一键扫描本机已安装软件生成候选规则，用户无需手动想关键词。
// 自动规则带"标题须同时含推广特征词"护栏，不会误关用户主动打开的主窗口。
// ============================================================================

import { useCallback, useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  Eye,
  Loader2,
  Monitor,
  Play,
  Plus,
  ScanSearch,
  ShieldCheck,
  ShieldOff,
  Sparkles,
  Square,
  Trash2,
} from 'lucide-react';
import { ConfirmDialog } from '../ConfirmDialog';
import { EmptyState } from '../EmptyState';
import { useToast } from '../Toast';
import {
  closePopupWindow,
  getPopupBlockerStatus,
  getPopupRuleHitCounts,
  listPopupHits,
  listPopupRules,
  listPopupWindows,
  savePopupRules,
  startPopupBlocker,
  stopPopupBlocker,
  suggestPopupRules,
  type PopupBlockerStatus,
  type PopupHit,
  type PopupMatchMode,
  type PopupRule,
  type PopupRuleHitCount,
  type PopupWindow,
} from '../../api/commands';
import type { ModuleRenderProps } from './moduleProps';

const newId = () => `rule-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;

export function PopupBlockerModule(_props: ModuleRenderProps) {
  const { t } = useTranslation('common');
  const { t: moduleT } = useTranslation('modules');
  const { showToast } = useToast();

  const [status, setStatus] = useState<PopupBlockerStatus | null>(null);
  const [rules, setRules] = useState<PopupRule[]>([]);
  const [hits, setHits] = useState<PopupHit[]>([]);
  const [hitCounts, setHitCounts] = useState<PopupRuleHitCount[]>([]);
  const [windows, setWindows] = useState<PopupWindow[]>([]);
  const [busy, setBusy] = useState(false);
  const [scanning, setScanning] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<string | null>(null);

  // 新增规则表单
  const [ruleName, setRuleName] = useState('');
  const [pattern, setPattern] = useState('');
  const [byTitle, setByTitle] = useState(true);
  const [matchMode, setMatchMode] = useState<PopupMatchMode>('contains');

  const refreshCounts = useCallback(async () => {
    try {
      setHitCounts(await getPopupRuleHitCounts());
    } catch {
      // 命中次数是辅助信息，失败不影响主流程。
    }
  }, []);

  const refresh = useCallback(async () => {
    try {
      const [s, r, h] = await Promise.all([
        getPopupBlockerStatus(),
        listPopupRules(),
        listPopupHits(),
      ]);
      setStatus(s);
      setRules(r);
      setHits(h);
      void refreshCounts();
    } catch (err) {
      showToast({ type: 'error', title: moduleT('popup.loadFailed'), description: String(err) });
    }
  }, [showToast, moduleT, refreshCounts]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // 守护线程运行时，定时刷新命中记录与次数，让用户看到实时拦截。
  useEffect(() => {
    if (!status?.running) return;
    const timer = window.setInterval(() => {
      void listPopupHits().then(setHits).catch(() => undefined);
      void refreshCounts();
    }, 1500);
    return () => window.clearInterval(timer);
  }, [status?.running, refreshCounts]);

  const persist = useCallback(async (next: PopupRule[]) => {
    setRules(next);
    try {
      await savePopupRules(next);
    } catch (err) {
      showToast({ type: 'error', title: moduleT('popup.saveFailed'), description: String(err) });
    }
  }, [showToast, moduleT]);

  const handleToggle = async () => {
    setBusy(true);
    try {
      const next = status?.running ? await stopPopupBlocker() : await startPopupBlocker();
      setStatus(next);
      showToast({
        type: 'success',
        title: next.running ? moduleT('popup.started') : moduleT('popup.stopped'),
      });
    } catch (err) {
      showToast({ type: 'error', title: moduleT('popup.toggleFailed'), description: String(err) });
    } finally {
      setBusy(false);
    }
  };

  const handleAdd = async () => {
    if (!ruleName.trim() || !pattern.trim()) {
      showToast({ type: 'warning', title: moduleT('popup.formRequired') });
      return;
    }
    const rule: PopupRule = {
      id: newId(),
      name: ruleName.trim(),
      byTitle,
      pattern: pattern.trim(),
      matchMode,
      enabled: true,
      source: 'manual',
      requirePromo: false,
    };
    await persist([...rules, rule]);
    setRuleName('');
    setPattern('');
  };

  /** 智能扫描：候选规则与现有规则按 id 合并，不覆盖用户手动规则。 */
  const handleSmartScan = async () => {
    setScanning(true);
    try {
      const suggested = await suggestPopupRules();
      const existingIds = new Set(rules.map(r => r.id));
      const fresh = suggested.filter(r => !existingIds.has(r.id));
      if (fresh.length === 0) {
        showToast({ type: 'info', title: moduleT('popup.smartScanNoNew') });
      } else {
        await persist([...rules, ...fresh]);
        showToast({
          type: 'success',
          title: moduleT('popup.smartScanDone'),
          description: moduleT('popup.smartScanDoneDesc', { count: fresh.length }),
        });
      }
    } catch (err) {
      showToast({ type: 'error', title: moduleT('popup.smartScanFailed'), description: String(err) });
    } finally {
      setScanning(false);
    }
  };

  const handleToggleRule = (id: string) => {
    void persist(rules.map(r => r.id === id ? { ...r, enabled: !r.enabled } : r));
  };

  const handleDelete = async () => {
    if (!pendingDelete) return;
    await persist(rules.filter(r => r.id !== pendingDelete));
    setPendingDelete(null);
  };

  const handleScanWindows = async () => {
    setBusy(true);
    try {
      setWindows(await listPopupWindows());
    } catch (err) {
      showToast({ type: 'error', title: moduleT('popup.scanFailed'), description: String(err) });
    } finally {
      setBusy(false);
    }
  };

  const handleCloseWindow = async (title: string) => {
    try {
      const ok = await closePopupWindow(title);
      showToast({
        type: ok ? 'success' : 'warning',
        title: ok ? moduleT('popup.closed') : moduleT('popup.closeFailed'),
      });
      if (ok) setWindows(prev => prev.filter(w => w.title !== title));
    } catch (err) {
      showToast({ type: 'error', title: moduleT('popup.closeFailed'), description: String(err) });
    }
  };

  const hitCountMap = useMemo(() => {
    const map = new Map<string, number>();
    for (const item of hitCounts) map.set(item.ruleName, item.count);
    return map;
  }, [hitCounts]);

  const activeRules = rules.filter(r => r.source !== 'auto');
  const autoRules = rules.filter(r => r.source === 'auto');
  const totalBlocked = hitCounts.reduce((sum, item) => sum + item.count, 0);

  return (
    <div className="flex flex-col gap-4">
      {/* 顶部状态横幅：参考管家类"智能拦截已开启"，突出一键开关 */}
      <div className="glass-block flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-4">
        <div className="flex items-center gap-3">
          <div className={`flex h-11 w-11 items-center justify-center rounded-xl ${status?.running ? 'bg-[var(--brand-green-10)]' : 'bg-[var(--bg-hover)]'}`}>
            <ShieldCheck className={`h-6 w-6 ${status?.running ? 'text-[var(--brand-green)]' : 'text-[var(--text-muted)]'}`} />
          </div>
          <div>
            <p className="text-sm font-semibold text-[var(--text-primary)]">
              {status?.running
                ? moduleT('popup.guardAllClear')
                : moduleT('popup.guardTitle')}
            </p>
            <p className="mt-0.5 text-xs text-[var(--text-muted)]">
              {status?.running
                ? moduleT('popup.guardRunning', { count: rules.filter(r => r.enabled).length })
                : moduleT('popup.guardIdle')}
              {totalBlocked > 0 && ` · ${moduleT('popup.totalBlocked', { count: totalBlocked })}`}
            </p>
            {status?.running && (
              <span className="mt-1 inline-flex items-center gap-1 rounded-full bg-[var(--brand-green-10)] px-2 py-0.5 text-[0.7rem] font-medium text-[var(--brand-green)]">
                <Sparkles className="h-3 w-3" />
                {moduleT('popup.smartEnabled')}
              </span>
            )}
          </div>
        </div>
        <button
          type="button"
          disabled={busy}
          onClick={() => void handleToggle()}
          className={`inline-flex items-center gap-2 rounded-lg px-4 py-2 text-sm font-medium text-white disabled:opacity-50 ${status?.running ? 'bg-[var(--color-danger)]' : 'bg-[var(--brand-green)]'}`}
        >
          {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : status?.running ? <Square className="h-4 w-4" /> : <Play className="h-4 w-4" />}
          {status?.running ? moduleT('popup.stop') : moduleT('popup.start')}
        </button>
      </div>

      {/* 智能扫描候选：软件列表，每行有拦截次数、建议、开关 */}
      <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 className="text-sm font-semibold text-[var(--text-primary)]">{moduleT('popup.smartRules')}</h3>
            <p className="mt-1 text-xs text-[var(--text-muted)]">{moduleT('popup.smartRulesDesc')}</p>
          </div>
          <button
            type="button"
            disabled={scanning}
            onClick={() => void handleSmartScan()}
            className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--brand-green)] px-3 py-1.5 text-xs font-medium text-white hover:opacity-90 disabled:opacity-50"
          >
            {scanning ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <ScanSearch className="h-3.5 w-3.5" />}
            {scanning ? moduleT('popup.scanning') : moduleT('popup.smartScan')}
          </button>
        </div>

        {autoRules.length === 0 ? (
          <div className="mt-3">
            <EmptyState
              icon={ScanSearch}
              title={moduleT('popup.noAutoRules')}
              description={moduleT('popup.noAutoRulesDesc')}
              compact
            />
          </div>
        ) : (
          <div className="mt-3 overflow-hidden rounded-lg border border-[var(--border-color)]">
            <div className="grid grid-cols-[1fr_auto_auto] gap-2 border-b border-[var(--border-color)] bg-[var(--bg-hover)] px-3 py-2 text-[0.7rem] font-medium text-[var(--text-muted)]">
              <span>{moduleT('popup.softwareName')}</span>
              <span className="w-20 text-center">{moduleT('popup.blockCount')}</span>
              <span className="w-16 text-center">{moduleT('popup.whetherBlock')}</span>
            </div>
            <div className="max-h-72 overflow-auto">
              {autoRules.map(rule => (
                <div key={rule.id} className="grid grid-cols-[1fr_auto_auto] items-center gap-2 border-b border-[var(--border-color)] px-3 py-2 last:border-0">
                  <div className="flex min-w-0 items-center gap-2">
                    <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded bg-[var(--brand-green-10)] text-[var(--brand-green)]">
                      <ShieldOff className="h-3.5 w-3.5" />
                    </span>
                    <span className="min-w-0">
                      <span className="block truncate text-sm text-[var(--text-primary)]" title={rule.name}>
                        {rule.name}
                      </span>
                      <span className="block text-[0.7rem] text-[var(--text-muted)]">{moduleT('popup.autoRuleHint')}</span>
                    </span>
                  </div>
                  <span className="w-20 text-center text-xs tabular-nums text-[var(--text-secondary)]">
                    {(hitCountMap.get(rule.name) ?? 0) > 0
                      ? moduleT('popup.blockedTimes', { count: hitCountMap.get(rule.name) ?? 0 })
                      : moduleT('popup.blocking')}
                  </span>
                  <span className="flex w-16 justify-center">
                    <button
                      type="button"
                      role="switch"
                      aria-checked={rule.enabled}
                      onClick={() => handleToggleRule(rule.id)}
                      className={`relative h-5 w-9 rounded-full transition-colors ${rule.enabled ? 'bg-[var(--brand-green)]' : 'bg-[var(--bg-hover)]'}`}
                      title={rule.enabled ? moduleT('popup.whetherBlock') : moduleT('popup.notBlocked')}
                    >
                      <span className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-all ${rule.enabled ? 'left-[1.15rem]' : 'left-0.5'}`} />
                    </button>
                  </span>
                </div>
              ))}
            </div>
          </div>
        )}
      </div>

      {/* 手动规则：保留原有"新增规则"能力，供高级用户精确控制 */}
      <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
        <h3 className="text-sm font-semibold text-[var(--text-primary)]">{moduleT('popup.addRule')}</h3>
        <p className="mt-1 text-xs text-[var(--text-muted)]">{moduleT('popup.addRuleDesc')}</p>
        <div className="mt-4 grid grid-cols-1 gap-3 md:grid-cols-2">
          <input
            value={ruleName}
            onChange={e => setRuleName(e.target.value)}
            placeholder={moduleT('popup.ruleNamePlaceholder')}
            className="rounded-lg border border-[var(--border-color)] bg-[var(--bg-main)] px-3 py-2 text-sm text-[var(--text-primary)] outline-none focus:border-[var(--brand-green)]"
          />
          <input
            value={pattern}
            onChange={e => setPattern(e.target.value)}
            placeholder={moduleT('popup.patternPlaceholder')}
            className="rounded-lg border border-[var(--border-color)] bg-[var(--bg-main)] px-3 py-2 text-sm text-[var(--text-primary)] outline-none focus:border-[var(--brand-green)]"
          />
        </div>
        <div className="mt-3 flex flex-wrap items-center gap-4">
          <label className="flex items-center gap-2 text-sm text-[var(--text-secondary)]">
            <input type="checkbox" checked={byTitle} onChange={e => setByTitle(e.target.checked)} className="h-4 w-4 accent-[var(--brand-green)]" />
            {moduleT('popup.byTitle')}
          </label>
          <select
            value={matchMode}
            onChange={e => setMatchMode(e.target.value as PopupMatchMode)}
            className="rounded-lg border border-[var(--border-color)] bg-[var(--bg-main)] px-3 py-1.5 text-sm text-[var(--text-primary)]"
          >
            <option value="contains">{moduleT('popup.matchContains')}</option>
            <option value="exact">{moduleT('popup.matchExact')}</option>
            <option value="prefix">{moduleT('popup.matchPrefix')}</option>
          </select>
          <button
            type="button"
            onClick={() => void handleAdd()}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--brand-green)] px-3 py-1.5 text-sm text-[var(--brand-green)] hover:bg-[var(--brand-green-10)]"
          >
            <Plus className="h-4 w-4" />{moduleT('popup.add')}
          </button>
        </div>

        {activeRules.length > 0 && (
          <div className="mt-4 flex flex-col gap-2 border-t border-[var(--border-color)] pt-4">
            <h4 className="text-xs font-semibold text-[var(--text-secondary)]">{moduleT('popup.ruleList')}</h4>
            {activeRules.map(rule => (
              <div key={rule.id} className="flex items-center justify-between gap-3 rounded-lg border border-[var(--border-color)] p-3">
                <div className="flex min-w-0 items-center gap-3">
                  <input type="checkbox" checked={rule.enabled} onChange={() => handleToggleRule(rule.id)} className="h-4 w-4 accent-[var(--brand-green)]" />
                  <div className="min-w-0">
                    <p className="truncate text-sm font-medium text-[var(--text-primary)]">{rule.name}</p>
                    <p className="truncate font-mono text-xs text-[var(--text-muted)]">
                      {rule.byTitle ? moduleT('popup.title') : moduleT('popup.className')}: {rule.pattern}
                    </p>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => setPendingDelete(rule.id)}
                  className="shrink-0 rounded-lg p-1.5 text-[var(--text-muted)] hover:bg-[var(--color-danger)]/10 hover:text-[var(--color-danger)]"
                  title={t('delete')}
                >
                  <Trash2 className="h-4 w-4" />
                </button>
              </div>
            ))}
          </div>
        )}
      </div>

      {/* 当前窗口 + 拦截记录 */}
      <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
        <div className="flex items-center justify-between">
          <h3 className="text-sm font-semibold text-[var(--text-primary)]">{moduleT('popup.hitLog')}</h3>
          <button
            type="button"
            disabled={busy}
            onClick={() => void handleScanWindows()}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-color)] px-3 py-1.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] disabled:opacity-50"
          >
            <Eye className="h-3.5 w-3.5" />{moduleT('popup.scanWindows')}
          </button>
        </div>

        {windows.length > 0 && (
          <div className="mt-3 border-b border-[var(--border-color)] pb-3">
            <h4 className="text-xs font-semibold text-[var(--text-secondary)]">{moduleT('popup.currentWindows')}</h4>
            <div className="mt-2 max-h-40 overflow-auto">
              {windows.map((w, idx) => (
                <div key={`${w.title}-${idx}`} className="flex items-center justify-between gap-2 py-1.5 text-xs">
                  <span className="flex min-w-0 items-center gap-2 text-[var(--text-primary)]">
                    <Monitor className="h-3.5 w-3.5 shrink-0 text-[var(--text-muted)]" />
                    <span className="truncate">{w.title}</span>
                  </span>
                  <button type="button" onClick={() => void handleCloseWindow(w.title)} className="shrink-0 text-[var(--color-danger)] hover:underline">
                    {moduleT('popup.closeWindow')}
                  </button>
                </div>
              ))}
            </div>
          </div>
        )}

        {hits.length === 0 ? (
          <p className="mt-2 text-xs text-[var(--text-muted)]">{moduleT('popup.noHits')}</p>
        ) : (
          <div className="mt-2 max-h-56 overflow-auto">
            {[...hits].reverse().map((hit, idx) => (
              <div key={`${hit.time}-${idx}`} className="flex items-center justify-between gap-2 border-b border-[var(--border-color)] py-1.5 text-xs last:border-0">
                <span className="min-w-0 truncate text-[var(--text-primary)]">{hit.title}</span>
                <span className={`shrink-0 ${hit.closed ? 'text-[var(--brand-green)]' : 'text-[var(--color-warning)]'}`}>
                  {hit.closed ? moduleT('popup.closedFlag') : moduleT('popup.closeRejected')}
                </span>
              </div>
            ))}
          </div>
        )}
      </div>

      <ConfirmDialog
        isOpen={pendingDelete !== null}
        title={moduleT('popup.deleteRule')}
        description={moduleT('popup.deleteRuleDesc')}
        onConfirm={() => void handleDelete()}
        onCancel={() => setPendingDelete(null)}
      />
    </div>
  );
}
