// ============================================================================
// 热键保护模块（腾讯电脑管家式应用热键列表）
//
// 【能力边界，界面必须如实说明】
// Windows 没有公开 API 能枚举“某个进程注册了哪个全局热键”。腾讯管家能列出
// 微信 Alt+A 截图等，靠的是长期维护的“应用默认热键知识库”+ 扫描已安装软件，
// 而非实时读取进程注册。本模块采用同样的思路：
//   1) 内置公开默认热键库（hotkeyCatalog）；
//   2) 扫描本机已安装软件做匹配，标出“已安装/未检测到”；
//   3) 用 RegisterHotKey 探测每个组合当前是否被占用（probeHotkey）。
// “开启保护”= 本机记住该热键并开启篡改提醒，定时复探占用变化后提示用户；
// 它不会、也无法真正注销或改写其他软件的热键。界面文案如实标注这些边界。
// ============================================================================

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  AlertTriangle,
  BellRing,
  ChevronDown,
  ChevronUp,
  Info,
  Keyboard,
  Loader2,
  RefreshCw,
  ShieldCheck,
  Trash2,
} from 'lucide-react';
import { Switch } from '../ui/Switch';
import { ConfirmDialog } from '../ConfirmDialog';
import { useToast } from '../Toast';
import {
  HOTKEY_MODIFIER,
  probeHotkey,
  scanInstalledSoftware,
  syncHotkeyBlacklist,
  type HotkeyProbeResult,
} from '../../api/commands';
import { useAppIcon } from '../../hooks/useAppIcons';
import {
  HOTKEY_CATALOG,
  formatHotkey,
  type HotkeyCatalogEntry,
} from '../../config/hotkeyCatalog';
import type { ModuleRenderProps } from './moduleProps';

const STORAGE_PROTECTED = 'lightc-hotkey-protected';
const STORAGE_REMOVED = 'lightc-hotkey-removed';
const STORAGE_TAMPER = 'lightc-hotkey-tamper';
/** 黑名单组合键的本地持久化（数组元素为 [modifiers, virtualKey]）。 */
const STORAGE_BLACKLIST = 'lightc-hotkey-blacklist';

/** 组合键稳定 id：用于黑名单集合比对。 */
function comboKey(modifiers: number, virtualKey: number): string {
  return `${modifiers}:${virtualKey}`;
}
/** 篡改提醒的复探间隔：30 秒，避免频繁 RegisterHotKey 干扰用户。 */
const TAMPER_CHECK_INTERVAL = 30_000;

/** 常用可探测按键（辅助区）。 */
const KEYS: Array<{ vk: number; label: string }> = [
  ...'ABCDEFGHIJKLMNOPQRSTUVWXYZ'.split('').map((c) => ({ vk: c.charCodeAt(0), label: c })),
];
const MODIFIER_OPTIONS = [
  { key: 'control' as const, label: 'Ctrl' },
  { key: 'alt' as const, label: 'Alt' },
  { key: 'shift' as const, label: 'Shift' },
  { key: 'win' as const, label: 'Win' },
];

function modifierText(modifiers: number): string {
  const parts: string[] = [];
  if (modifiers & HOTKEY_MODIFIER.control) parts.push('Ctrl');
  if (modifiers & HOTKEY_MODIFIER.alt) parts.push('Alt');
  if (modifiers & HOTKEY_MODIFIER.shift) parts.push('Shift');
  if (modifiers & HOTKEY_MODIFIER.win) parts.push('Win');
  return parts.join(' + ');
}

function keyLabel(vk: number): string {
  if (vk >= 0x70 && vk <= 0x7b) return `F${vk - 0x70 + 1}`;
  const found = KEYS.find((k) => k.vk === vk);
  return found ? found.label : `0x${vk.toString(16).toUpperCase()}`;
}

/** 安全读取本地字符串集合。 */
function readSet(key: string): Set<string> {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return new Set();
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? new Set(parsed.map(String)) : new Set();
  } catch {
    return new Set();
  }
}

function writeSet(key: string, set: Set<string>): void {
  try {
    localStorage.setItem(key, JSON.stringify([...set]));
  } catch {
    /* 存储不可用时静默降级，仅影响持久化 */
  }
}

/** 列表行：一个应用的默认热键。 */
interface HotkeyRow extends HotkeyCatalogEntry {
  installed: boolean;
  occupied: boolean | null; // null = 未探测
  iconPath: string; // 匹配到的已安装软件图标路径，用于真实图标
}

/** 读取本地黑名单（[modifiers, virtualKey][]）。 */
function readBlacklist(): Array<[number, number]> {
  try {
    const raw = localStorage.getItem(STORAGE_BLACKLIST);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((item) => Array.isArray(item) && item.length === 2)
      .map((item) => [Number(item[0]), Number(item[1])] as [number, number]);
  } catch {
    return [];
  }
}

function writeBlacklist(list: Array<[number, number]>): void {
  try {
    localStorage.setItem(STORAGE_BLACKLIST, JSON.stringify(list));
  } catch {
    /* 忽略存储失败 */
  }
}

/** 真实图标组件：优先后端提取的图标，失败降级为知识库内置 glyph。 */
function HotkeyIcon({ row }: { row: HotkeyRow }) {
  const icon = useAppIcon(row.iconPath || undefined, 32);
  if (icon) {
    return <img src={icon} alt="" className="h-8 w-8 shrink-0 rounded-lg object-contain" aria-hidden="true" />;
  }
  return (
    <span
      className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-sm text-white"
      style={{ backgroundColor: row.color }}
      aria-hidden="true"
    >
      {row.glyph}
    </span>
  );
}

export function HotkeyModule(_props: ModuleRenderProps) {
  const { t: moduleT } = useTranslation('modules');
  const { showToast } = useToast();

  const [rows, setRows] = useState<HotkeyRow[]>([]);
  const [scanning, setScanning] = useState(false);
  const [protectedSet, setProtectedSet] = useState<Set<string>>(() => readSet(STORAGE_PROTECTED));
  const [removedSet, setRemovedSet] = useState<Set<string>>(() => readSet(STORAGE_REMOVED));
  const [tamperEnabled, setTamperEnabled] = useState<boolean>(() => localStorage.getItem(STORAGE_TAMPER) === '1');
  const [removeTarget, setRemoveTarget] = useState<HotkeyRow | null>(null);
  /** 删除确认框里的「加入热键黑名单」勾选（腾讯管家式）。 */
  const [blockOnRemove, setBlockOnRemove] = useState(true);
  /** 当前黑名单组合键集合，来自本地持久化。 */
  const [blacklist, setBlacklist] = useState<Set<string>>(
    () => new Set(readBlacklist().map(([m, v]) => comboKey(m, v))),
  );
  const [showAdvanced, setShowAdvanced] = useState(false);

  // 辅助探测区状态
  const [selectedModifiers, setSelectedModifiers] = useState<number>(HOTKEY_MODIFIER.control | HOTKEY_MODIFIER.alt);
  const [selectedKey, setSelectedKey] = useState<number>(0x41);
  const [probeResult, setProbeResult] = useState<HotkeyProbeResult | null>(null);
  const [probing, setProbing] = useState(false);

  /** 上一次探测到的占用状态，用于篡改检测。 */
  const occupancyRef = useRef<Map<string, boolean>>(new Map());
  const tamperEnabledRef = useRef(tamperEnabled);
  tamperEnabledRef.current = tamperEnabled;
  const protectedRef = useRef(protectedSet);
  protectedRef.current = protectedSet;

  /** 扫描已安装软件 + 探测占用，构建列表。 */
  const buildRows = useCallback(async (existingRemoved?: Set<string>) => {
    setScanning(true);
    try {
      let installedNames = new Set<string>();
      // app name → 图标路径（DisplayIcon / InstallLocation），用于真实图标
      const iconByApp: Array<{ text: string; icon: string }> = [];
      try {
        const scan = await scanInstalledSoftware(true);
        installedNames = new Set(
          scan.apps.map((a) => `${a.name} ${a.publisher}`.toLowerCase()),
        );
        for (const app of scan.apps) {
          const icon = app.display_icon || app.install_location || '';
          if (icon) {
            iconByApp.push({ text: `${app.name} ${app.publisher}`.toLowerCase(), icon });
          }
        }
      } catch {
        /* 扫描失败时全部按“未检测到”展示，不影响热键库露出 */
      }

      const removed = existingRemoved ?? removedSet;
      const base = HOTKEY_CATALOG.filter((entry) => !removed.has(entry.id));
      const built: HotkeyRow[] = await Promise.all(
        base.map(async (entry) => {
          const installed = entry.matchNames.some((kw) => {
            const needle = kw.toLowerCase();
            for (const name of installedNames) {
              if (name.includes(needle)) return true;
            }
            return false;
          });
          // 找到第一个匹配已安装软件的图标路径。
          let iconPath = '';
          if (installed) {
            for (const kw of entry.matchNames) {
              const needle = kw.toLowerCase();
              const hit = iconByApp.find((item) => item.text.includes(needle));
              if (hit) { iconPath = hit.icon; break; }
            }
          }
          let occupied: boolean | null = null;
          try {
            const probe = await probeHotkey(entry.modifiers, entry.virtualKey);
            if (!probe.message.startsWith('检测失败') && !probe.message.startsWith('请至少')) {
              occupied = probe.occupied;
            }
          } catch {
            occupied = null;
          }
          return { ...entry, installed, occupied, iconPath };
        }),
      );
      setRows(built);
      // 记录占用快照，作为篡改检测的基线。
      const snap = new Map<string, boolean>();
      built.forEach((r) => { if (r.occupied !== null) snap.set(r.id, r.occupied); });
      occupancyRef.current = snap;
    } finally {
      setScanning(false);
    }
  }, [removedSet]);

  useEffect(() => {
    void buildRows();
    // 仅在挂载时扫描一次，后续由按钮/移除操作显式触发。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /** 挂载与黑名单变化时，同步到后端占位服务（仅运行期生效）。 */
  useEffect(() => {
    const combos: Array<[number, number]> = [...blacklist].map((key) => {
      const [m, v] = key.split(':').map(Number);
      return [m, v] as [number, number];
    });
    void syncHotkeyBlacklist(combos).catch(() => undefined);
  }, [blacklist]);

  /** 篡改提醒：定时复探受保护热键，占用状态变化则提示。 */
  useEffect(() => {
    if (!tamperEnabled) return;
    const timer = window.setInterval(async () => {
      if (!tamperEnabledRef.current) return;
      for (const row of rows) {
        if (!protectedRef.current.has(row.id)) continue;
        try {
          const probe = await probeHotkey(row.modifiers, row.virtualKey);
          if (probe.message.startsWith('检测失败') || probe.message.startsWith('请至少')) continue;
          const prev = occupancyRef.current.get(row.id);
          if (prev !== undefined && prev !== probe.occupied) {
            occupancyRef.current.set(row.id, probe.occupied);
            showToast({
              type: 'warning',
              title: moduleT('hotkey.tamperAlertTitle'),
              description: moduleT('hotkey.tamperAlertDesc', {
                name: row.appName,
                key: formatHotkey(row.modifiers, row.virtualKey),
              }),
            });
          }
        } catch {
          /* 单次探测失败忽略，下轮重试 */
        }
      }
    }, TAMPER_CHECK_INTERVAL);
    return () => window.clearInterval(timer);
  }, [tamperEnabled, rows, showToast, moduleT]);

  const toggleProtected = (id: string) => {
    setProtectedSet((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      writeSet(STORAGE_PROTECTED, next);
      return next;
    });
  };

  const toggleTamper = (checked: boolean) => {
    setTamperEnabled(checked);
    try { localStorage.setItem(STORAGE_TAMPER, checked ? '1' : '0'); } catch { /* 忽略 */ }
  };

  const handleRemove = useCallback(() => {
    if (!removeTarget) return;
    const next = new Set(removedSet);
    next.add(removeTarget.id);
    setRemovedSet(next);
    writeSet(STORAGE_REMOVED, next);
    const nextProtected = new Set(protectedSet);
    nextProtected.delete(removeTarget.id);
    setProtectedSet(nextProtected);
    writeSet(STORAGE_PROTECTED, nextProtected);

    // 腾讯管家式：勾选「加入黑名单」时，LightC 占位该组合键，
    // 使其他软件无法再注册（详见 hotkey_blocker.rs 的能力边界）。
    let blockedCount = 0;
    if (blockOnRemove) {
      const key = comboKey(removeTarget.modifiers, removeTarget.virtualKey);
      const nextBlacklist = new Set(blacklist);
      nextBlacklist.add(key);
      setBlacklist(nextBlacklist);
      writeBlacklist([...nextBlacklist].map((k) => {
        const [m, v] = k.split(':').map(Number);
        return [m, v] as [number, number];
      }));
      blockedCount = 1;
    }

    setRemoveTarget(null);
    void buildRows(next);
    showToast({
      type: 'success',
      title: moduleT('hotkey.removeDone'),
      description: blockedCount > 0 ? moduleT('hotkey.blockAddedDesc') : undefined,
    });
  }, [removeTarget, removedSet, protectedSet, blacklist, blockOnRemove, buildRows, showToast, moduleT]);

  const handleRestore = () => {
    const empty = new Set<string>();
    setRemovedSet(empty);
    writeSet(STORAGE_REMOVED, empty);
    // 恢复默认列表时同步解除占用，避免残留的黑名单继续占用组合键。
    setBlacklist(new Set());
    writeBlacklist([]);
    void buildRows(empty);
  };

  const handleProbe = useCallback(async () => {
    setProbing(true);
    try {
      setProbeResult(await probeHotkey(selectedModifiers, selectedKey));
    } catch (err) {
      showToast({ type: 'error', title: moduleT('hotkey.probeFailed'), description: String(err) });
    } finally {
      setProbing(false);
    }
  }, [selectedModifiers, selectedKey, showToast, moduleT]);

  const installedCount = rows.filter((r) => r.installed).length;
  const protectedCount = rows.filter((r) => protectedSet.has(r.id)).length;
  const protectedIds = useMemo(() => protectedSet, [protectedSet]);

  return (
    <div className="flex flex-col gap-4">
      {/* 顶部横幅：受保护数量 + 篡改提醒（对齐截图3） */}
      <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
        <div className="flex flex-wrap items-center gap-4">
          <div className="flex h-14 w-14 shrink-0 items-center justify-center rounded-2xl bg-[var(--brand-green-10)] text-[var(--brand-green)]">
            <ShieldCheck className="h-7 w-7" />
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-lg font-semibold text-[var(--text-primary)]">
                {moduleT('hotkey.protectionBanner', { count: protectedCount })}
              </h2>
              <button
                type="button"
                onClick={() => toggleTamper(!tamperEnabled)}
                className={`inline-flex items-center gap-1 rounded-full px-2.5 py-1 text-xs ${
                  tamperEnabled
                    ? 'bg-[var(--brand-green-10)] text-[var(--brand-green)]'
                    : 'bg-[var(--color-warning)]/10 text-[var(--color-warning)]'
                }`}
                title={moduleT('hotkey.tamperHint')}
              >
                <BellRing className="h-3.5 w-3.5" />
                {tamperEnabled ? moduleT('hotkey.tamperOn') : moduleT('hotkey.tamperOff')}
              </button>
            </div>
            <p className="mt-1 text-xs text-[var(--text-muted)]">{moduleT('hotkey.protectionDesc')}</p>
          </div>
          <button
            type="button"
            disabled={scanning}
            onClick={() => void buildRows()}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-color)] px-3 py-1.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] disabled:opacity-50"
          >
            {scanning ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RefreshCw className="h-3.5 w-3.5" />}
            {scanning ? moduleT('hotkey.scanning') : moduleT('hotkey.scanApps')}
          </button>
        </div>
      </div>

      {/* 能力边界说明 */}
      <div className="flex items-start gap-2 rounded-xl border border-[var(--color-warning)]/30 bg-[var(--color-warning)]/10 px-4 py-3 text-xs text-[var(--color-warning)]">
        <Info className="mt-0.5 h-4 w-4 shrink-0" />
        <span>{moduleT('hotkey.protectionTip')}</span>
      </div>

      {/* 应用热键表格 */}
      <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)]">
        <div className="flex items-center justify-between border-b border-[var(--border-color)] px-5 py-3">
          <h3 className="text-sm font-semibold text-[var(--text-primary)]">
            {moduleT('hotkey.scanTitle')}
          </h3>
          <span className="text-xs text-[var(--text-muted)]">
            {installedCount} / {rows.length} {moduleT('hotkey.installed')}
          </span>
        </div>

        {rows.length === 0 ? (
          <div className="flex flex-col items-center gap-3 px-5 py-10 text-center">
            <Keyboard className="h-8 w-8 text-[var(--text-muted)]" />
            <div>
              <p className="text-sm text-[var(--text-primary)]">{moduleT('hotkey.emptyList')}</p>
              <p className="mt-1 text-xs text-[var(--text-muted)]">{moduleT('hotkey.emptyListDesc')}</p>
            </div>
            <button
              type="button"
              onClick={handleRestore}
              className="rounded-lg border border-[var(--border-color)] px-3 py-1.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
            >
              {moduleT('hotkey.restore')}
            </button>
          </div>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full min-w-[720px] text-left text-sm">
              <thead>
                <tr className="border-b border-[var(--border-color)] text-xs text-[var(--text-muted)]">
                  <th className="px-5 py-2.5 font-medium">{moduleT('hotkey.colApp')}</th>
                  <th className="px-3 py-2.5 font-medium">{moduleT('hotkey.colHotkey')}</th>
                  <th className="px-3 py-2.5 font-medium">{moduleT('hotkey.colPurpose')}</th>
                  <th className="px-3 py-2.5 font-medium">{moduleT('hotkey.colAi')}</th>
                  <th className="px-3 py-2.5 text-center font-medium">{moduleT('hotkey.colProtected')}</th>
                  <th className="px-5 py-2.5 text-right font-medium">{moduleT('hotkey.colAction')}</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((row) => {
                  const isProtected = protectedIds.has(row.id);
                  const isBlocked = blacklist.has(comboKey(row.modifiers, row.virtualKey));
                  return (
                    <tr key={row.id} className="border-b border-[var(--border-color)]/60 last:border-0 hover:bg-[var(--bg-hover)]/60">
                      <td className="px-5 py-3">
                        <div className="flex items-center gap-2.5">
                          <HotkeyIcon row={row} />
                          <div className="min-w-0">
                            <p className="truncate font-medium text-[var(--text-primary)]">
                              {row.appName}
                              {isBlocked && (
                                <span className="ml-1.5 rounded bg-[var(--color-warning)]/15 px-1.5 py-0.5 text-[0.65rem] text-[var(--color-warning)]">
                                  {moduleT('hotkey.blockedBadge')}
                                </span>
                              )}
                            </p>
                            <p className={`text-[0.7rem] ${row.installed ? 'text-[var(--brand-green)]' : 'text-[var(--text-muted)]'}`}>
                              {row.installed ? moduleT('hotkey.installed') : moduleT('hotkey.notInstalled')}
                            </p>
                          </div>
                        </div>
                      </td>
                      <td className="px-3 py-3">
                        <span className="rounded-md border border-[var(--border-color)] bg-[var(--bg-card)] px-2 py-1 font-mono text-xs text-[var(--text-primary)]">
                          {formatHotkey(row.modifiers, row.virtualKey)}
                        </span>
                      </td>
                      <td className="px-3 py-3 text-[var(--text-secondary)]">{row.purposeLabel}</td>
                      <td className="px-3 py-3">
                        {row.recommended ? (
                          <div className="flex flex-col gap-0.5">
                            <span className="inline-flex w-fit items-center gap-1 rounded-full bg-[var(--brand-green-10)] px-2 py-0.5 text-[0.7rem] text-[var(--brand-green)]">
                              ✨ {moduleT('hotkey.aiRecommend')}
                            </span>
                            <span className="text-[0.7rem] text-[var(--text-muted)]">{moduleT('hotkey.aiRecent')}</span>
                          </div>
                        ) : (
                          <span className="text-[0.75rem] text-[var(--text-muted)]">{moduleT('hotkey.aiNone')}</span>
                        )}
                      </td>
                      <td className="px-3 py-3">
                        <div className="flex flex-col items-center gap-1">
                          <Switch checked={isProtected} onChange={() => toggleProtected(row.id)} aria-label={row.appName} />
                          <span className={`text-[0.7rem] ${row.occupied === true ? 'text-[var(--color-warning)]' : 'text-[var(--text-muted)]'}`}>
                            {row.occupied === null
                              ? moduleT('hotkey.aiEstimated')
                              : row.occupied
                                ? moduleT('hotkey.occupied')
                                : moduleT('hotkey.idle')}
                          </span>
                        </div>
                      </td>
                      <td className="px-5 py-3 text-right">
                        <button
                          type="button"
                          onClick={() => setRemoveTarget(row)}
                          className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-xs text-[var(--color-danger)] hover:bg-[var(--color-danger)]/10"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                          {moduleT('hotkey.remove')}
                        </button>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* 辅助：组合键占用探测（保留原能力） */}
      <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)]">
        <button
          type="button"
          onClick={() => setShowAdvanced((v) => !v)}
          className="flex w-full items-center justify-between px-5 py-3 text-sm font-semibold text-[var(--text-primary)]"
        >
          <span>{moduleT('hotkey.basicProbe')}</span>
          {showAdvanced ? <ChevronUp className="h-4 w-4" /> : <ChevronDown className="h-4 w-4" />}
        </button>
        {showAdvanced && (
          <div className="border-t border-[var(--border-color)] px-5 py-4">
            <p className="text-xs text-[var(--text-muted)]">{moduleT('hotkey.probeDesc')}</p>
            <div className="mt-3 flex flex-wrap gap-2">
              {MODIFIER_OPTIONS.map((opt) => (
                <button
                  key={opt.key}
                  type="button"
                  onClick={() => { setSelectedModifiers((p) => p ^ HOTKEY_MODIFIER[opt.key]); setProbeResult(null); }}
                  className={`rounded-lg border px-3 py-1.5 text-sm ${
                    selectedModifiers & HOTKEY_MODIFIER[opt.key]
                      ? 'border-[var(--brand-green)] bg-[var(--brand-green-10)] text-[var(--brand-green)]'
                      : 'border-[var(--border-color)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]'
                  }`}
                >
                  {opt.label}
                </button>
              ))}
            </div>
            <div className="mt-3 grid max-h-32 grid-cols-9 gap-1.5 overflow-auto">
              {KEYS.map((k) => (
                <button
                  key={k.vk}
                  type="button"
                  onClick={() => { setSelectedKey(k.vk); setProbeResult(null); }}
                  className={`rounded-md border py-1.5 text-xs ${
                    selectedKey === k.vk
                      ? 'border-[var(--brand-green)] bg-[var(--brand-green-10)] text-[var(--brand-green)]'
                      : 'border-[var(--border-color)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]'
                  }`}
                >
                  {k.label}
                </button>
              ))}
            </div>
            <div className="mt-4 flex flex-wrap items-center gap-3">
              <button
                type="button"
                disabled={probing}
                onClick={() => void handleProbe()}
                className="inline-flex items-center gap-2 rounded-lg bg-[var(--brand-green)] px-4 py-2 text-sm font-medium text-white hover:opacity-90 disabled:opacity-50"
              >
                {probing ? <Loader2 className="h-4 w-4 animate-spin" /> : <Keyboard className="h-4 w-4" />}
                {moduleT('hotkey.probe')}
              </button>
              <span className="font-mono text-sm text-[var(--text-primary)]">
                {modifierText(selectedModifiers)} + {keyLabel(selectedKey)}
              </span>
            </div>
            {probeResult && (
              <div className={`mt-4 flex items-center gap-2 rounded-lg px-4 py-3 text-sm ${
                probeResult.occupied
                  ? 'bg-[var(--color-warning)]/10 text-[var(--color-warning)]'
                  : 'bg-[var(--brand-green-10)] text-[var(--brand-green)]'
              }`}>
                {probeResult.occupied ? <AlertTriangle className="h-4 w-4" /> : <Info className="h-4 w-4" />}
                <span>{probeResult.message}</span>
              </div>
            )}
          </div>
        )}
      </div>

      <ConfirmDialog
        isOpen={removeTarget !== null}
        title={moduleT('hotkey.removeTitle')}
        description={moduleT('hotkey.removeDesc')}
        confirmText={moduleT('hotkey.remove')}
        onConfirm={handleRemove}
        onCancel={() => setRemoveTarget(null)}
      >
        <label className="mt-1 flex cursor-pointer items-start gap-2.5 rounded-lg border border-[var(--border-color)] bg-[var(--bg-main)] px-3 py-2.5">
          <input
            type="checkbox"
            checked={blockOnRemove}
            onChange={(e) => setBlockOnRemove(e.currentTarget.checked)}
            className="mt-0.5 h-4 w-4 shrink-0 accent-[var(--brand-green)]"
          />
          <span className="min-w-0">
            <span className="block text-sm text-[var(--text-primary)]">{moduleT('hotkey.blacklistOption')}</span>
            <span className="mt-0.5 block text-[0.7rem] leading-relaxed text-[var(--text-muted)]">
              {moduleT('hotkey.blacklistOptionDesc')}
            </span>
          </span>
        </label>
      </ConfirmDialog>
    </div>
  );
}
