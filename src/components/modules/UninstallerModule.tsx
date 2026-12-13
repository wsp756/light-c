// ============================================================================
// 软件卸载模块
//
// 扫描本机已安装软件，调用官方卸载器，卸载后扫描残留并支持隔离区还原。
// 与 LeftoversModule 的分工：LeftoversModule 做全局残留分析，本模块以
// 「某个具体软件」为中心组织卸载流程，两者互不替代。
// ============================================================================

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import {
  ArchiveRestore,
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  CalendarDays,
  FolderOpen,
  Loader2,
  RefreshCw,
  Search,
  Shield,
  Trash2,
  Undo2,
  Zap,
} from 'lucide-react';
import {
  diffInstallSnapshot,
  emptyQuarantineBatch,
  autoScanPortableApps,
  forceUninstall,
  InstalledApp,
  InstalledAppsResult,
  listQuarantine,
  openInFolder,
  pickPortableFolder,
  PortableScanResult,
  QuarantineEntry,
  quarantinePaths,
  restoreQuarantineBatch,
  runUninstaller,
  scanForceUninstallTargets,
  scanInstalledSoftware,
  scanPortableApps,
  scanResidual,
  takeInstallSnapshot,
  type ForceUninstallResult,
  type ForceUninstallScan,
} from '../../api/commands';
import { ConfirmDialog } from '../ConfirmDialog';
import { EmptyState } from '../EmptyState';
import { useToast } from '../Toast';
import { formatSize } from '../../utils/format';
import { useAppIcon, useAppIcons } from '../../hooks/useAppIcons';
import type { ModuleRenderProps } from './moduleProps';

type Tab = 'apps' | 'portable' | 'quarantine';
type AppFilter = 'all' | 'unpopular' | 'recent' | 'rare' | 'large' | 'win';
/** 可排序列 */
type SortKey = 'name' | 'source' | 'size' | 'lastUsed' | 'installDate';
type SortDir = 'asc' | 'desc';

/** 不受欢迎软件关键词（广告/捆绑/推广类），用于"不受欢迎"筛选 */
const UNPOPULAR_KEYWORDS = [
  'adware', 'pup', 'toolbar', 'browser helper', 'bundle', 'promo', ' coupon',
  '广告', '推广', '助手', '导航', '壁纸', 'desktop', 'search protect',
];

/** 把注册表 InstallDate(YYYYMMDD) 格式化为 YYYY-MM-DD */
function formatInstallDate(raw: string): string {
  if (/^\d{8}$/.test(raw)) {
    return `${raw.slice(0, 4)}-${raw.slice(4, 6)}-${raw.slice(6, 8)}`;
  }
  return raw || '—';
}

/** 软件简介：优先注册表 Comments，否则用发布者 + 版本组合成一句简介。 */
function appDescription(app: InstalledApp): string {
  const comment = app.comments.trim();
  if (comment) return comment;
  if (app.publisher) {
    return `${app.publisher}${app.version ? ` · ${app.version}` : ''}`;
  }
  return app.version || '';
}

/** 图标来源：DisplayIcon 优先，其次从安装目录推断。 */
function appIconPath(app: InstalledApp): string {
  if (app.display_icon && /^\w:[\\/]/.test(app.display_icon)) return app.display_icon;
  if (app.install_location) {
    // 安装目录本身不是图标文件，但 Shell 会返回目录图标，作为兜底。
    return app.install_location;
  }
  return '';
}

/** 单行应用图标：真实图标优先，失败降级为首字母方块。 */
function AppIcon({ app }: { app: InstalledApp }) {
  const icon = useAppIcon(appIconPath(app), 32);
  if (icon) {
    return <img src={icon} alt="" className="h-8 w-8 shrink-0 rounded-lg object-contain" aria-hidden="true" />;
  }
  return (
    <span
      className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-sm font-semibold text-white"
      style={{ backgroundColor: 'var(--brand-green)' }}
      aria-hidden="true"
    >
      {(app.name || '?').slice(0, 1).toUpperCase()}
    </span>
  );
}

/** 判断安装日期是否在最近 N 天内 */
function installedWithinDays(raw: string, days: number): boolean {
  if (!/^\d{8}$/.test(raw)) return false;
  const y = Number(raw.slice(0, 4));
  const m = Number(raw.slice(4, 6));
  const d = Number(raw.slice(6, 8));
  const installed = new Date(y, m - 1, d).getTime();
  if (Number.isNaN(installed)) return false;
  return Date.now() - installed <= days * 24 * 60 * 60 * 1000;
}

export function UninstallerModule(_props: ModuleRenderProps) {
  const { t: commonT } = useTranslation('common');
  const { t: moduleT } = useTranslation('modules');
  const { showToast } = useToast();

  const [tab, setTab] = useState<Tab>('apps');
  const [result, setResult] = useState<InstalledAppsResult | null>(null);
  const [loading, setLoading] = useState(false);
  const [keyword, setKeyword] = useState('');
  const [appFilter, setAppFilter] = useState<AppFilter>('all');
  const [sortKey, setSortKey] = useState<SortKey>('name');
  const [sortDir, setSortDir] = useState<SortDir>('asc');
  const [includeSystem, setIncludeSystem] = useState(false);
  const [selected, setSelected] = useState<InstalledApp | null>(null);
  const [confirmUninstall, setConfirmUninstall] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [snapshotPath, setSnapshotPath] = useState('');
  const [snapshotReady, setSnapshotReady] = useState(false);

  const [quarantine, setQuarantine] = useState<QuarantineEntry[]>([]);
  const [quarantineLoading, setQuarantineLoading] = useState(false);
  const [restoreBatch, setRestoreBatch] = useState<string | null>(null);
  const [emptyBatch, setEmptyBatch] = useState<string | null>(null);

  /** 右键菜单：记录鼠标位置与对应软件，点击外部/Esc 自动收起。 */
  const [contextMenu, setContextMenu] = useState<{ x: number; y: number; app: InstalledApp } | null>(null);
  /** 菜单渲染到 body 后用真实尺寸夹取位置，避免超出视口；未测量前先隐藏，消除闪现。 */
  const contextMenuRef = useRef<HTMLDivElement | null>(null);
  const [contextPos, setContextPos] = useState<{ left: number; top: number } | null>(null);
  /** 普通卸载 or 强力卸载，决定确认框走哪条分支。 */
  const [uninstallMode, setUninstallMode] = useState<'normal' | 'force'>('normal');
  const [forceScan, setForceScan] = useState<ForceUninstallScan | null>(null);
  const [forceSelected, setForceSelected] = useState<Set<string>>(new Set());
  const [forceConfirm, setForceConfirm] = useState(false);
  const [forceResult, setForceResult] = useState<ForceUninstallResult | null>(null);

  /** 便携软件：用户选择的容器目录与扫描结果。 */
  const [portableRoot, setPortableRoot] = useState('');
  const [portableResult, setPortableResult] = useState<PortableScanResult | null>(null);
  const [portableLoading, setPortableLoading] = useState(false);
  /** 自动扫描是否包含可移动盘（U 盘）。 */
  const [autoIncludeRemovable, setAutoIncludeRemovable] = useState(false);

  useEffect(() => {
    if (!contextMenu) return;
    const close = () => setContextMenu(null);
    const onKey = (event: KeyboardEvent) => { if (event.key === 'Escape') close(); };
    window.addEventListener('pointerdown', close);
    window.addEventListener('keydown', onKey);
    window.addEventListener('blur', close);
    return () => {
      window.removeEventListener('pointerdown', close);
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('blur', close);
    };
  }, [contextMenu]);

  const loadApps = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      setResult(await scanInstalledSoftware(includeSystem));
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      setError(message);
      showToast({ type: 'error', title: moduleT('uninstaller.loadFailed'), description: message });
    } finally {
      setLoading(false);
    }
  }, [includeSystem, showToast, moduleT]);

  /** 扫描指定容器目录下的便携软件。 */
  const scanPortable = useCallback(async (root: string) => {
    setPortableRoot(root);
    setPortableLoading(true);
    setError(null);
    try {
      setPortableResult(await scanPortableApps(root));
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      setError(message);
      showToast({ type: 'error', title: moduleT('uninstaller.portableScanFailed'), description: message });
    } finally {
      setPortableLoading(false);
    }
  }, [showToast, moduleT]);

  /** 选择便携软件容器目录并扫描。 */
  const handlePickPortable = useCallback(async () => {
    try {
      const folder = await pickPortableFolder();
      if (folder) {
        await scanPortable(folder);
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      showToast({ type: 'error', title: moduleT('uninstaller.portableScanFailed'), description: message });
    }
  }, [scanPortable, showToast, moduleT]);

  /** 自动扫描便携软件：参考 BCU，无需选择目录。 */
  const handleAutoScanPortable = useCallback(async () => {
    setPortableLoading(true);
    setError(null);
    try {
      const result = await autoScanPortableApps(autoIncludeRemovable);
      setPortableRoot('');
      setPortableResult(result);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      setError(message);
      showToast({ type: 'error', title: moduleT('uninstaller.portableScanFailed'), description: message });
    } finally {
      setPortableLoading(false);
    }
  }, [autoIncludeRemovable, showToast, moduleT]);

  // 菜单挂在 document.body 上（fixed 相对视口），clientX/clientY 可直接使用。
  // 每次位置变化都按真实宽高夹取到视口内；首帧尚未测量时保持隐藏，避免先闪现在鼠标处再跳位。
  useLayoutEffect(() => {
    if (!contextMenu) {
      return;
    }
    const el = contextMenuRef.current;
    if (!el) {
      return;
    }
    const { width, height } = el.getBoundingClientRect();
    const margin = 8;
    const left = Math.max(margin, Math.min(contextMenu.x, window.innerWidth - width - margin));
    const top = Math.max(margin, Math.min(contextMenu.y, window.innerHeight - height - margin));
    setContextPos({ left, top });
  }, [contextMenu]);

  useEffect(() => {
    void loadApps();
  }, [loadApps]);

  const loadQuarantine = useCallback(async () => {
    setQuarantineLoading(true);
    try {
      setQuarantine(await listQuarantine());
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      showToast({ type: 'error', title: moduleT('uninstaller.quarantineLoadFailed'), description: message });
    } finally {
      setQuarantineLoading(false);
    }
  }, [showToast, moduleT]);

  useEffect(() => {
    if (tab === 'quarantine') {
      void loadQuarantine();
    }
  }, [tab, loadQuarantine]);

  /** 各类筛选的判定 */
  const matchesFilter = useCallback((app: InstalledApp, filter: AppFilter): boolean => {
    switch (filter) {
      case 'all':
        return true;
      case 'unpopular': {
        const text = `${app.name} ${app.publisher}`.toLowerCase();
        return UNPOPULAR_KEYWORDS.some(k => text.includes(k));
      }
      case 'recent':
        return installedWithinDays(app.install_date, 90);
      case 'rare':
        // 无 ETW 使用追踪，"不常用"按安装超过 1 年且无使用记录近似，文案里会说明。
        return /^\d{8}$/.test(app.install_date) && !installedWithinDays(app.install_date, 365);
      case 'large':
        return app.estimated_size >= 200 * 1024 * 1024; // ≥200MB
      case 'win':
        return app.publisher.toLowerCase().includes('microsoft')
          || app.kind === 'msi' || app.is_system_component;
      default:
        return true;
    }
  }, []);

  /** 顶部各标签的数量（基于当前搜索词之前的全量列表） */
  const filterCounts = useMemo(() => {
    const base = result?.apps ?? [];
    const counts: Record<AppFilter, number> = {
      all: base.length,
      unpopular: 0,
      recent: 0,
      rare: 0,
      large: 0,
      win: 0,
    };
    for (const app of base) {
      (Object.keys(counts) as AppFilter[]).forEach(key => {
        if (matchesFilter(app, key)) counts[key] += 1;
      });
    }
    return counts;
  }, [result, matchesFilter]);

  const filteredApps = useMemo(() => {
    if (!result) {
      return [];
    }
    const needle = keyword.trim().toLowerCase();
    return result.apps.filter(app => {
      const matchKeyword = !needle
        || app.name.toLowerCase().includes(needle)
        || app.publisher.toLowerCase().includes(needle);
      return matchKeyword && matchesFilter(app, appFilter);
    });
  }, [result, keyword, appFilter, matchesFilter]);

  /** 排序后的应用列表。安装日期用 YYYYMMDD 字符串比较即等价于时间先后。 */
  const sortedApps = useMemo(() => {
    const factor = sortDir === 'asc' ? 1 : -1;
    return [...filteredApps].sort((a, b) => {
      let cmp = 0;
      switch (sortKey) {
        case 'name':
          cmp = a.name.localeCompare(b.name, undefined, { sensitivity: 'base' });
          break;
        case 'source':
          cmp = (a.install_source || a.publisher).localeCompare(b.install_source || b.publisher);
          break;
        case 'size':
          cmp = a.estimated_size - b.estimated_size;
          break;
        case 'installDate':
          cmp = a.install_date.localeCompare(b.install_date);
          break;
        case 'lastUsed':
          cmp = 0; // 无 ETW 使用追踪，最近使用列恒为“未知”，排序稳定即可。
          break;
      }
      // 名称相同再用注册表键打破平局，保证顺序稳定。
      return cmp === 0 ? a.registry_key.localeCompare(b.registry_key) : cmp * factor;
    });
  }, [filteredApps, sortKey, sortDir]);

  /** 批量预加载当前可见软件的真实图标。 */
  const visibleIconPaths = useMemo(
    () => sortedApps.map(appIconPath).filter(Boolean),
    [sortedApps],
  );
  useAppIcons(visibleIconPaths, 32);

  /** 点击表头切换排序：同列升降切换，换列默认升序（大小/日期默认降序更符合直觉）。 */
  const toggleSort = useCallback((key: SortKey) => {
    if (key === sortKey) {
      setSortDir(dir => (dir === 'asc' ? 'desc' : 'asc'));
    } else {
      setSortKey(key);
      setSortDir(key === 'size' || key === 'installDate' ? 'desc' : 'asc');
    }
  }, [sortKey]);

  /** 表头单元格：显示排序箭头并响应点击。 */
  const sortHeader = (key: SortKey, label: string, align: 'left' | 'right' | 'center' = 'left') => (
    <button
      type="button"
      onClick={() => toggleSort(key)}
      className={`flex w-full items-center gap-1 ${align === 'right' ? 'justify-end' : align === 'center' ? 'justify-center' : ''} hover:text-[var(--text-primary)] transition-colors`}
      title={moduleT('uninstaller.sortHint')}
    >
      <span>{label}</span>
      {sortKey === key
        ? (sortDir === 'asc' ? <ArrowUp className="h-3 w-3" /> : <ArrowDown className="h-3 w-3" />)
        : <ArrowUpDown className="h-3 w-3 opacity-40" />}
    </button>
  );

  /** 安装追踪第一步：对目标目录做快照。路径由用户填写，后端会校验安全性。 */
  const handleTakeSnapshot = useCallback(async () => {
    if (!selected || !snapshotPath.trim()) {
      showToast({ type: 'warning', title: moduleT('uninstaller.snapshotNeedPath') });
      return;
    }
    setBusy(true);
    try {
      const snapshot = await takeInstallSnapshot(selected.name, snapshotPath.trim());
      // 快照对象由后端返回，这里只保留必要字段供下一步对比。
      sessionStorage.setItem('lightc-install-snapshot', JSON.stringify(snapshot));
      setSnapshotReady(true);
      showToast({
        type: 'success',
        title: moduleT('uninstaller.snapshotDone'),
        description: moduleT('uninstaller.snapshotDoneDesc', { count: snapshot.paths.length }),
      });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      showToast({ type: 'error', title: moduleT('uninstaller.snapshotFailed'), description: message });
    } finally {
      setBusy(false);
    }
  }, [selected, snapshotPath, showToast, moduleT]);

  /** 安装追踪第二步：对比快照，列出新增/消失的路径。 */
  const handleDiffSnapshot = useCallback(async () => {
    setBusy(true);
    try {
      const raw = sessionStorage.getItem('lightc-install-snapshot');
      if (!raw) {
        showToast({ type: 'warning', title: moduleT('uninstaller.snapshotMissing') });
        return;
      }
      const diff = await diffInstallSnapshot(JSON.parse(raw));
      showToast({
        type: 'info',
        title: moduleT('uninstaller.diffDone'),
        description: `${moduleT('uninstaller.addedPaths')}: ${diff.added_paths.length} / ${moduleT('uninstaller.removedPaths')}: ${diff.removed_paths.length}`,
      });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      showToast({ type: 'error', title: moduleT('uninstaller.diffFailed'), description: message });
    } finally {
      setBusy(false);
    }
  }, [showToast, moduleT]);

  /** 执行卸载。默认静默，用户可在确认框看到实际命令。 */
  const handleUninstall = useCallback(async () => {
    if (!selected) {
      return;
    }
    setConfirmUninstall(false);
    setBusy(true);
    setError(null);
    try {
      const uninstallResult = await runUninstaller(selected, true);
      showToast({
        type: uninstallResult.exit_code === 0 ? 'success' : 'warning',
        title: moduleT('uninstaller.uninstallDone'),
        description: uninstallResult.message,
      });
      // 卸载后扫描残留，让用户能立即隔离相关文件。
      const residual = await scanResidual(selected.name);
      // 只自动隔离名称明确相关的残留，其余条目交给用户在残留模块里自行判断，避免误移其他软件的数据。
      const needle = selected.name.toLowerCase();
      const related = residual.leftovers.filter(item => item.app_name.toLowerCase().includes(needle));
      if (related.length > 0) {
        const paths = related.map(item => item.path);
        const entries = await quarantinePaths(selected.name, paths);
        showToast({
          type: 'info',
          title: moduleT('uninstaller.residualQuarantined'),
          description: moduleT('uninstaller.residualCount', {
            count: entries.length,
            skipped: residual.leftovers.length - related.length,
          }),
        });
      }
      await loadApps();
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      setError(message);
      showToast({ type: 'error', title: moduleT('uninstaller.uninstallFailed'), description: message });
    } finally {
      setBusy(false);
      setSelected(null);
    }
  }, [selected, showToast, moduleT, loadApps]);

  /** 右键「安装目录」：目录直接钻入，文件则选中所在目录。 */
  const handleOpenInstallDir = useCallback(async (app: InstalledApp) => {
    setContextMenu(null);
    const target = app.install_location.trim();
    if (!target) {
      showToast({ type: 'warning', title: moduleT('uninstaller.forceNoInstallDir') });
      return;
    }
    try {
      await openInFolder(target);
    } catch (err) {
      showToast({ type: 'error', title: moduleT('uninstaller.uninstallFailed'), description: String(err) });
    }
  }, [showToast, moduleT]);

  /** 右键「普通卸载」：只调用软件自带的卸载器，与列表按钮一致。 */
  const handleStartNormalUninstall = useCallback((app: InstalledApp) => {
    setContextMenu(null);
    setSelected(app);
    setSnapshotPath(app.install_location);
    setSnapshotReady(false);
    setUninstallMode('normal');
    setForceScan(null);
    setForceResult(null);
    setConfirmUninstall(true);
  }, []);

  /** 右键「强力卸载」：先扫描候选，把清单交给用户逐项核对后再删。 */
  const handleStartForceUninstall = useCallback(async (app: InstalledApp) => {
    setContextMenu(null);
    setSelected(app);
    setUninstallMode('force');
    setForceResult(null);
    setBusy(true);
    try {
      const scan = await scanForceUninstallTargets(app);
      setForceScan(scan);
      setForceSelected(new Set(scan.targets.map(item => item.path)));
      setForceConfirm(true);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      showToast({ type: 'error', title: moduleT('uninstaller.forceFailed'), description: message });
    } finally {
      setBusy(false);
    }
  }, [showToast, moduleT]);

  /** 确认强力卸载：官方卸载器 + 永久删除勾选残留，不进隔离区。 */
  const handleConfirmForceUninstall = useCallback(async () => {
    if (!selected || !forceScan) return;
    setForceConfirm(false);
    setBusy(true);
    try {
      const paths = forceScan.targets
        .filter(item => item.kind !== 'registry' && forceSelected.has(item.path))
        .map(item => item.path);
      const registryPaths = forceScan.targets
        .filter(item => item.kind === 'registry' && forceSelected.has(item.path))
        .map(item => item.path);
      const result = await forceUninstall(selected, paths, registryPaths);
      setForceResult(result);
      const failed = result.failedPaths.length + result.failedRegistry.length;
      showToast({
        type: failed > 0 ? 'warning' : 'success',
        title: moduleT('uninstaller.forceDone'),
        description: result.message,
      });
      await loadApps();
      // 便携软件被删后目录已不存在，重新扫描使其从列表消失。
      // portableRoot 为空表示当前是自动扫描模式，需重跑自动扫描。
      if (selected?.is_portable) {
        if (portableRoot) {
          await scanPortable(portableRoot);
        } else {
          const refreshed = await autoScanPortableApps(autoIncludeRemovable);
          setPortableResult(refreshed);
        }
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      setError(message);
      showToast({ type: 'error', title: moduleT('uninstaller.forceFailed'), description: message });
    } finally {
      setBusy(false);
      setSelected(null);
      setForceScan(null);
    }
  }, [selected, forceScan, forceSelected, showToast, moduleT, loadApps, portableRoot, autoIncludeRemovable, scanPortable]);

  const toggleForceTarget = useCallback((path: string) => {
    setForceSelected((prev) => {
      const next = new Set(prev);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  }, []);

  const allForceSelected = forceScan
    ? forceScan.targets.length > 0 && forceSelected.size === forceScan.targets.length
    : false;
  const toggleAllForceTargets = useCallback(() => {
    if (!forceScan) return;
    setForceSelected(allForceSelected ? new Set() : new Set(forceScan.targets.map(item => item.path)));
  }, [forceScan, allForceSelected]);

  const handleRestore = useCallback(async (batchId: string) => {
    setBusy(true);
    try {
      const restored = await restoreQuarantineBatch(batchId);
      showToast({
        type: 'success',
        title: moduleT('uninstaller.restored'),
        description: moduleT('uninstaller.restoredCount', { count: restored }),
      });
      setRestoreBatch(null);
      await loadQuarantine();
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      showToast({ type: 'error', title: moduleT('uninstaller.restoreFailed'), description: message });
    } finally {
      setBusy(false);
    }
  }, [showToast, moduleT, loadQuarantine]);

  const handleEmptyBatch = useCallback(async (batchId: string) => {
    setBusy(true);
    try {
      await emptyQuarantineBatch(batchId);
      setEmptyBatch(null);
      await loadQuarantine();
      showToast({ type: 'success', title: moduleT('uninstaller.emptied') });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      showToast({ type: 'error', title: moduleT('uninstaller.emptyFailed'), description: message });
    } finally {
      setBusy(false);
    }
  }, [showToast, moduleT, loadQuarantine]);

  const groupedBatches = useMemo(() => {
    const groups = new Map<string, QuarantineEntry[]>();
    for (const entry of quarantine) {
      const list = groups.get(entry.batch_id) ?? [];
      list.push(entry);
      groups.set(entry.batch_id, list);
    }
    return Array.from(groups.entries());
  }, [quarantine]);

  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-center gap-2">
        <button
          className="rounded-md px-3 py-1.5 text-sm"
          data-active={tab === 'apps'}
          onClick={() => setTab('apps')}
        >
          {moduleT('uninstaller.tabApps')}
        </button>
        <button
          className="rounded-md px-3 py-1.5 text-sm"
          data-active={tab === 'portable'}
          onClick={() => setTab('portable')}
        >
          {moduleT('uninstaller.tabPortable')}
        </button>
        <button
          className="rounded-md px-3 py-1.5 text-sm"
          data-active={tab === 'quarantine'}
          onClick={() => setTab('quarantine')}
        >
          {moduleT('uninstaller.tabQuarantine')}
        </button>
      </div>

      {tab === 'apps' ? (
        <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
          <h2 className="mb-3 text-sm font-semibold text-[var(--text-primary)]">{moduleT('uninstaller.listTitle')}</h2>
          <div className="mb-3 flex flex-wrap items-center gap-3">
            <div className="flex min-w-48 flex-1 items-center gap-2 rounded-md border px-3 py-1.5">
              <Search className="h-4 w-4 text-[var(--text-muted)]" />
              <input
                className="w-full bg-transparent text-sm outline-none"
                placeholder={moduleT('uninstaller.searchPlaceholder')}
                value={keyword}
                onChange={event => setKeyword(event.target.value)}
              />
            </div>
            <label className="flex items-center gap-1.5 text-sm">
              <input
                type="checkbox"
                checked={includeSystem}
                onChange={event => setIncludeSystem(event.target.checked)}
              />
              {moduleT('uninstaller.includeSystem')}
            </label>
            <button
              className="flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-sm"
              onClick={() => void loadApps()}
              disabled={loading}
            >
              {loading ? <Loader2 className="h-4 w-4 animate-spin" /> : <RefreshCw className="h-4 w-4" />}
              {commonT('refresh')}
            </button>
          </div>

          {/* 顶部筛选标签：全部 / 不受欢迎 / 最近安装 / 不常用 / 占用空间 / Win应用 */}
          <div className="mb-3 flex flex-wrap items-center gap-1.5 border-b border-[var(--border-color)] pb-2">
            {(['all', 'unpopular', 'recent', 'rare', 'large', 'win'] as AppFilter[]).map(filter => (
              <button
                key={filter}
                className={`rounded-md px-2.5 py-1 text-xs transition-colors ${
                  appFilter === filter
                    ? 'bg-[var(--brand-green-10)] font-medium text-[var(--brand-green)]'
                    : 'text-[var(--text-muted)] hover:bg-[var(--bg-hover)]'
                }`}
                onClick={() => setAppFilter(filter)}
              >
                {moduleT(`uninstaller.filter.${filter}`)}
                <span className="ml-1 tabular-nums opacity-70">({filterCounts[filter]})</span>
              </button>
            ))}
          </div>
          {appFilter === 'rare' && (
            <p className="mb-3 flex items-center gap-1.5 rounded-md bg-[var(--color-warning)]/10 px-2.5 py-1.5 text-xs text-[var(--color-warning)]">
              <Shield className="h-3.5 w-3.5 shrink-0" />
              {moduleT('uninstaller.rareNote')}
            </p>
          )}

          <p className="mb-3 flex items-center gap-1.5 text-xs text-[var(--text-muted)]">
            <Shield className="h-3.5 w-3.5 shrink-0" />
            {moduleT('uninstaller.safetyNote')}
          </p>
          <p className="mb-3 text-xs text-[var(--text-muted)]">{moduleT('uninstaller.contextMenuHint')}</p>

          {error && <p className="mb-3 text-sm text-[var(--color-danger)]">{error}</p>}

          {loading && result === null ? (
            <div className="flex items-center gap-2 py-8 text-sm text-[var(--text-muted)]">
              <Loader2 className="h-4 w-4 animate-spin" />
              {moduleT('uninstaller.loading')}
            </div>
          ) : filteredApps.length === 0 ? (
            <EmptyState
              icon={Search}
              title={moduleT('uninstaller.noApps')}
              description={moduleT('uninstaller.noAppsDesc')}
              compact
            />
          ) : (
            <div className="overflow-hidden rounded-lg border border-[var(--border-color)]">
              {/* 表头：点击可排序 */}
              <div className="grid grid-cols-[minmax(0,2fr)_minmax(0,1.3fr)_72px_90px_88px_56px] gap-2 border-b border-[var(--border-color)] bg-[var(--bg-hover)] px-3 py-2 text-[0.7rem] font-medium text-[var(--text-muted)]">
                {sortHeader('name', moduleT('uninstaller.colName'))}
                {sortHeader('source', moduleT('uninstaller.colSource'))}
                {sortHeader('size', moduleT('uninstaller.colSize'), 'right')}
                {sortHeader('lastUsed', moduleT('uninstaller.colLastUsed'), 'center')}
                {sortHeader('installDate', moduleT('uninstaller.colInstallDate'), 'center')}
                <span className="text-center">{moduleT('uninstaller.colAction')}</span>
              </div>
              {/* 数据行 */}
              <div className="max-h-[32rem] overflow-auto">
                {sortedApps.map(app => (
                  <div
                    key={`${app.registry_hive}-${app.registry_key}`}
                    className="grid grid-cols-[minmax(0,2fr)_minmax(0,1.3fr)_72px_90px_88px_56px] items-center gap-2 border-b border-[var(--border-color)] px-3 py-2 text-xs last:border-0 hover:bg-[var(--bg-hover)]"
                    onContextMenu={(event) => {
                      event.preventDefault();
                      setContextPos(null);
                      setContextMenu({ x: event.clientX, y: event.clientY, app });
                    }}
                  >
                    <div className="flex min-w-0 items-center gap-2.5">
                      <AppIcon app={app} />
                      <div className="min-w-0">
                        <p className="truncate font-medium text-[var(--text-primary)]" title={app.name}>{app.name}</p>
                        <p className="truncate text-[0.7rem] text-[var(--text-muted)]" title={appDescription(app)}>
                          {appDescription(app) || app.publisher}
                        </p>
                      </div>
                    </div>
                    <span className="truncate text-[var(--text-secondary)]" title={app.install_source || app.publisher}>
                      {app.install_source
                        ? app.install_source.split('\\').slice(-2).join('\\')
                        : (app.publisher || moduleT('uninstaller.sourceUnknown'))}
                    </span>
                    <span className="text-right tabular-nums text-[var(--text-secondary)]">
                      {app.estimated_size > 0 ? formatSize(app.estimated_size) : '—'}
                    </span>
                    <span className="text-center text-[var(--text-muted)]">{moduleT('uninstaller.lastUsedUnknown')}</span>
                    <span className="flex items-center justify-center gap-1 text-[var(--text-secondary)]">
                      {app.install_date ? <CalendarDays className="h-3 w-3 opacity-60" /> : null}
                      {formatInstallDate(app.install_date)}
                    </span>
                    <span className="flex justify-center">
                      <button
                        className="rounded-md border border-[var(--color-danger)] px-2 py-1 text-[0.7rem] text-[var(--color-danger)] hover:bg-[var(--color-danger)]/10"
                        onClick={() => void handleStartForceUninstall(app)}
                      >
                        {moduleT('uninstaller.uninstall')}
                      </button>
                    </span>
                  </div>
                ))}
              </div>
            </div>
          )}
          {result && (
            <p className="mt-3 text-xs text-[var(--text-muted)]">
              {moduleT('uninstaller.scannedCount', { count: result.scanned_count, shown: result.apps.length })}
            </p>
          )}
        </div>
      ) : tab === 'portable' ? (
        <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
          <h2 className="mb-3 text-sm font-semibold text-[var(--text-primary)]">{moduleT('uninstaller.portableTitle')}</h2>
          <p className="mb-3 text-xs text-[var(--text-muted)]">{moduleT('uninstaller.portableDesc')}</p>
          <div className="mb-3 flex flex-wrap items-center gap-2">
            <button
              className="flex items-center gap-1.5 rounded-md bg-[var(--brand-green)] px-3 py-1.5 text-sm text-white"
              onClick={() => void handleAutoScanPortable()}
              disabled={busy || portableLoading}
            >
              {portableLoading ? <Loader2 className="h-4 w-4 animate-spin" /> : <Search className="h-4 w-4" />}
              {moduleT('uninstaller.portableAutoScan')}
            </button>
            <label className="flex cursor-pointer items-center gap-1.5 text-xs text-[var(--text-muted)]">
              <input
                type="checkbox"
                checked={autoIncludeRemovable}
                onChange={(event) => setAutoIncludeRemovable(event.target.checked)}
                disabled={busy || portableLoading}
              />
              {moduleT('uninstaller.portableIncludeRemovable')}
            </label>
            <span className="mx-1 h-4 w-px bg-[var(--border-color)]" />
            <button
              className="flex items-center gap-1.5 rounded-md border border-[var(--brand-green)] px-3 py-1.5 text-sm text-[var(--brand-green)]"
              onClick={() => void handlePickPortable()}
              disabled={busy || portableLoading}
            >
              <FolderOpen className="h-4 w-4" />
              {moduleT('uninstaller.portableChoose')}
            </button>
            {portableRoot && (
              <button
                className="flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-sm"
                onClick={() => void scanPortable(portableRoot)}
                disabled={busy || portableLoading}
              >
                <RefreshCw className="h-4 w-4" />
                {commonT('refresh')}
              </button>
            )}
          </div>
          {portableRoot && (
            <p className="mb-3 truncate text-xs text-[var(--text-muted)]" title={portableRoot}>
              {moduleT('uninstaller.portableRoot')}：{portableRoot}
            </p>
          )}
          <p className="mb-3 flex items-center gap-1.5 rounded-md bg-[var(--color-warning)]/10 px-2.5 py-1.5 text-xs text-[var(--color-warning)]">
            <Shield className="h-3.5 w-3.5 shrink-0" />
            {moduleT('uninstaller.portableNote')}
          </p>
          {error && <p className="mb-3 text-sm text-[var(--color-danger)]">{error}</p>}

          {portableLoading && portableResult === null ? (
            <div className="flex items-center gap-2 py-8 text-sm text-[var(--text-muted)]">
              <Loader2 className="h-4 w-4 animate-spin" />
              {moduleT('uninstaller.loading')}
            </div>
          ) : !portableResult ? (
            <EmptyState
              icon={FolderOpen}
              title={moduleT('uninstaller.portableIdleTitle')}
              description={moduleT('uninstaller.portableIdleDesc')}
              compact
            />
          ) : portableResult.apps.length === 0 ? (
            <EmptyState
              icon={Search}
              title={moduleT('uninstaller.portableEmptyTitle')}
              description={moduleT('uninstaller.portableEmptyDesc')}
              compact
            />
          ) : (
            <div className="overflow-hidden rounded-lg border border-[var(--border-color)]">
              <div className="max-h-[32rem] overflow-auto">
                {portableResult.apps.map(app => (
                  <div
                    key={app.registry_key}
                    className="flex items-center gap-3 border-b border-[var(--border-color)] px-3 py-2.5 text-xs last:border-0 hover:bg-[var(--bg-hover)]"
                  >
                    <AppIcon app={app} />
                    <div className="min-w-0 flex-1">
                      <p className="truncate font-medium text-[var(--text-primary)]" title={app.name}>{app.name}</p>
                      <p className="truncate text-[0.7rem] text-[var(--text-muted)]" title={app.install_location}>
                        {app.install_location}
                      </p>
                    </div>
                    <span className="rounded bg-[var(--brand-green-10)] px-1.5 py-0.5 text-[0.65rem] text-[var(--brand-green)]">
                      {moduleT('uninstaller.portableBadge')}
                    </span>
                    <button
                      className="flex items-center gap-1 rounded-md border px-2 py-1 text-[0.7rem] hover:bg-[var(--bg-hover)]"
                      onClick={() => void openInFolder(app.install_location).catch(err => {
                        showToast({ type: 'error', title: moduleT('uninstaller.uninstallFailed'), description: String(err) });
                      })}
                    >
                      <FolderOpen className="h-3.5 w-3.5" />
                      {moduleT('uninstaller.portableOpen')}
                    </button>
                    <button
                      className="flex items-center gap-1 rounded-md border border-[var(--color-danger)] px-2 py-1 text-[0.7rem] text-[var(--color-danger)] hover:bg-[var(--color-danger)]/10"
                      onClick={() => void handleStartForceUninstall(app)}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                      {moduleT('uninstaller.uninstall')}
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}
          {portableResult && (
            <p className="mt-3 text-xs text-[var(--text-muted)]">
              {moduleT('uninstaller.portableScanned', {
                found: portableResult.apps.length,
                scanned: portableResult.scannedCount,
                skipped: portableResult.skippedCount,
                roots: portableResult.rootsCount ?? 1,
              })}
            </p>
          )}
        </div>
      ) : (
        <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
          <h2 className="mb-3 text-sm font-semibold text-[var(--text-primary)]">{moduleT('uninstaller.quarantineTitle')}</h2>
          <p className="mb-3 text-xs text-[var(--text-muted)]">{moduleT('uninstaller.quarantineNote')}</p>
          {quarantineLoading ? (
            <div className="flex items-center gap-2 py-8 text-sm text-[var(--text-muted)]">
              <Loader2 className="h-4 w-4 animate-spin" />
              {moduleT('uninstaller.loading')}
            </div>
          ) : groupedBatches.length === 0 ? (
            <EmptyState
              icon={ArchiveRestore}
              title={moduleT('uninstaller.noQuarantine')}
              description={moduleT('uninstaller.noQuarantineDesc')}
              compact
            />
          ) : (
            <div className="flex flex-col gap-3">
              {groupedBatches.map(([batchId, entries]) => (
                <div key={batchId} className="rounded-md border px-3 py-2">
                  <div className="mb-2 flex items-center justify-between">
                    <div>
                      <p className="text-sm font-medium">{entries[0]?.app_name}</p>
                      <p className="text-xs text-[var(--text-muted)]">
                        {moduleT('uninstaller.batchItemCount', { count: entries.length })}
                      </p>
                    </div>
                    <div className="flex gap-2">
                      <button
                        className="flex items-center gap-1 rounded-md border px-2 py-1 text-xs"
                        onClick={() => setRestoreBatch(batchId)}
                      >
                        <Undo2 className="h-3.5 w-3.5" />
                        {moduleT('uninstaller.restore')}
                      </button>
                      <button
                        className="flex items-center gap-1 rounded-md border border-[var(--color-danger)] px-2 py-1 text-xs text-[var(--color-danger)]"
                        onClick={() => setEmptyBatch(batchId)}
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                        {moduleT('uninstaller.empty')}
                      </button>
                    </div>
                  </div>
                  <div className="max-h-32 overflow-auto text-xs text-[var(--text-muted)]">
                    {entries.map((entry, index) => (
                      <p key={`${entry.original_path}-${index}`} className="truncate">
                        {entry.original_path}
                      </p>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {selected && (
        <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
          <h2 className="mb-3 text-sm font-semibold text-[var(--text-primary)]">{moduleT('uninstaller.traceTitle')}</h2>
          <p className="mb-3 text-xs text-[var(--text-muted)]">{moduleT('uninstaller.traceNote')}</p>
          <div className="flex flex-wrap items-center gap-2">
            <input
              className="min-w-64 flex-1 rounded-md border bg-transparent px-3 py-1.5 text-sm outline-none"
              placeholder={moduleT('uninstaller.tracePathPlaceholder')}
              value={snapshotPath}
              onChange={event => setSnapshotPath(event.target.value)}
            />
            <button
              className="rounded-md border px-3 py-1.5 text-sm"
              disabled={busy}
              onClick={() => void handleTakeSnapshot()}
            >
              {moduleT('uninstaller.takeSnapshot')}
            </button>
            <button
              className="rounded-md border px-3 py-1.5 text-sm"
              disabled={busy || !snapshotReady}
              onClick={() => void handleDiffSnapshot()}
            >
              {moduleT('uninstaller.diffSnapshot')}
            </button>
          </div>
        </div>
      )}

      {/* 右键菜单：安装目录 / 普通卸载 / 强力卸载
          ⚠️ 必须 createPortal 到 document.body：页面进入动画会在模块容器上残留
          transform: translateY(0)，它仍是 fixed 的包含块，菜单若留在模块树里，
          clientX/clientY 会被叠加容器偏移，表现为「菜单离鼠标很远」。 */}
      {contextMenu && createPortal(
        <div
          ref={contextMenuRef}
          className="fixed z-[10040] min-w-44 overflow-hidden rounded-lg border border-[var(--border-color)] bg-[var(--bg-elevated)] py-1 shadow-2xl"
          style={{
            left: contextPos?.left ?? contextMenu.x,
            top: contextPos?.top ?? contextMenu.y,
            visibility: contextPos ? 'visible' : 'hidden',
          }}
          onPointerDown={(event) => event.stopPropagation()}
        >
          <button
            type="button"
            className="flex w-full items-center gap-2 px-3 py-2 text-left text-sm hover:bg-[var(--bg-hover)]"
            onClick={() => void handleOpenInstallDir(contextMenu.app)}
          >
            <FolderOpen className="h-4 w-4 text-[var(--text-muted)]" />
            {moduleT('uninstaller.contextOpenFolder')}
          </button>
          <button
            type="button"
            className="flex w-full items-center gap-2 px-3 py-2 text-left text-sm hover:bg-[var(--bg-hover)]"
            onClick={() => handleStartNormalUninstall(contextMenu.app)}
          >
            <Trash2 className="h-4 w-4 text-[var(--text-muted)]" />
            {moduleT('uninstaller.contextNormalUninstall')}
          </button>
          <button
            type="button"
            className="flex w-full items-center gap-2 border-t border-[var(--border-color)] px-3 py-2 text-left text-sm text-[var(--color-danger)] hover:bg-[var(--color-danger)]/10"
            onClick={() => void handleStartForceUninstall(contextMenu.app)}
          >
            <Zap className="h-4 w-4" />
            {moduleT('uninstaller.contextForceUninstall')}
          </button>
        </div>,
        document.body,
      )}

      {forceResult && (
        <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
          <h2 className="mb-2 text-sm font-semibold text-[var(--text-primary)]">{moduleT('uninstaller.forceResultTitle')}</h2>
          <p className="text-xs text-[var(--text-secondary)]">
            {moduleT('uninstaller.forceResult', {
              files: forceResult.deletedPaths.length,
              regs: forceResult.deletedRegistry.length,
              failed: forceResult.failedPaths.length + forceResult.failedRegistry.length,
            })}
          </p>
          {(forceResult.failedPaths.length > 0 || forceResult.failedRegistry.length > 0) && (
            <div className="mt-2 max-h-28 overflow-auto rounded-md bg-[var(--color-warning)]/10 p-2 text-xs text-[var(--color-warning)]">
              {[...forceResult.failedPaths, ...forceResult.failedRegistry].map((item, index) => (
                <p key={`${item}-${index}`} className="truncate">{item}</p>
              ))}
            </div>
          )}
        </div>
      )}

      <ConfirmDialog
        isOpen={confirmUninstall && uninstallMode === 'normal'}
        title={moduleT('uninstaller.confirmTitle')}
        description={selected ? moduleT('uninstaller.confirmDesc', { name: selected.name }) : ''}
        onCancel={() => setConfirmUninstall(false)}
        onConfirm={() => void handleUninstall()}
      />
      <ConfirmDialog
        isOpen={forceConfirm && forceScan !== null}
        title={moduleT('uninstaller.forceConfirmTitle')}
        description={selected && forceScan ? moduleT('uninstaller.forceConfirmDesc', {
          count: forceScan.targets.length,
          size: formatSize(forceScan.totalSize),
        }) : ''}
        warning={forceScan?.warning}
        confirmText={moduleT('uninstaller.forceConfirmButton')}
        isDanger
        isConfirming={busy}
        onCancel={() => setForceConfirm(false)}
        onConfirm={() => void handleConfirmForceUninstall()}
      >
        {forceScan && (
          <div className="space-y-2">
            <div className="flex items-center justify-between text-xs text-[var(--text-muted)]">
              <span>{moduleT('uninstaller.forceSelectedCount', { count: forceSelected.size, total: forceScan.targets.length })}</span>
              <button
                type="button"
                className="rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                onClick={toggleAllForceTargets}
              >
                {allForceSelected ? moduleT('uninstaller.forceSelectNone') : moduleT('uninstaller.forceSelectAll')}
              </button>
            </div>
            {forceScan.targets.length === 0 ? (
              <p className="text-xs text-[var(--text-muted)]">{moduleT('uninstaller.forceNoTargets')}</p>
            ) : (
              <div className="max-h-52 overflow-auto rounded-lg border border-[var(--border-color)]">
                {forceScan.targets.map((target) => (
                  <label
                    key={target.path}
                    className="flex items-start gap-2 border-b border-[var(--border-color)] px-2 py-1.5 text-xs last:border-0 hover:bg-[var(--bg-hover)]"
                  >
                    <input
                      type="checkbox"
                      className="mt-0.5 shrink-0"
                      checked={forceSelected.has(target.path)}
                      onChange={() => toggleForceTarget(target.path)}
                    />
                    <span className="min-w-0 flex-1">
                      <span className="flex items-center gap-1.5">
                        <span className="shrink-0 rounded bg-[var(--bg-hover)] px-1 py-0.5 text-[0.68rem] text-[var(--text-muted)]">
                          {target.kind === 'registry'
                            ? moduleT('uninstaller.forceKindRegistry')
                            : target.kind === 'directory'
                              ? moduleT('uninstaller.forceKindDirectory')
                              : moduleT('uninstaller.forceKindFile')}
                        </span>
                        <span className="truncate font-mono" title={target.path}>{target.path}</span>
                      </span>
                      <span className="mt-0.5 block text-[var(--text-muted)]">
                        {target.reason}{target.size > 0 ? ` · ${formatSize(target.size)}` : ''}
                      </span>
                    </span>
                  </label>
                ))}
              </div>
            )}
          </div>
        )}
      </ConfirmDialog>
      <ConfirmDialog
        isOpen={restoreBatch !== null}
        title={moduleT('uninstaller.restoreConfirmTitle')}
        description={moduleT('uninstaller.restoreConfirmDesc')}
        onCancel={() => setRestoreBatch(null)}
        onConfirm={() => void handleRestore(restoreBatch!)}
      />
      <ConfirmDialog
        isOpen={emptyBatch !== null}
        title={moduleT('uninstaller.emptyConfirmTitle')}
        description={moduleT('uninstaller.emptyConfirmDesc')}
        isDanger
        onCancel={() => setEmptyBatch(null)}
        onConfirm={() => void handleEmptyBatch(emptyBatch!)}
      />
      {busy && <div className="sr-only" role="status">{commonT('loading')}</div>}
    </div>
  );
}
