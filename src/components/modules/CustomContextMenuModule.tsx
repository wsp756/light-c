// ============================================================================
// 右键菜单自定义模块
//
// 与 ContextMenuModule（清理失效项）不同：这里负责新增由用户定义的菜单项。
// 后端只写 HKCU，且只操作带 LightC 专属标记的键，不碰第三方系统菜单。
// ============================================================================

import { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { AlertTriangle, ListPlus, MousePointerClick, Plus, RefreshCw, Trash2 } from 'lucide-react';
import { ConfirmDialog } from '../ConfirmDialog';
import { EmptyState } from '../EmptyState';
import { useToast } from '../Toast';
import {
  addCustomMenu,
  listCustomMenus,
  removeCustomMenu,
  type AddCustomMenuInput,
  type CustomMenuEntry,
  type MenuScope,
} from '../../api/commands';
import type { ModuleRenderProps } from './moduleProps';

const newKeyName = () => `lightc_${Date.now().toString(36)}`;

export function CustomContextMenuModule({ isPageActive = true }: ModuleRenderProps) {
  const { t } = useTranslation('common');
  const { t: moduleT } = useTranslation('modules');
  const { showToast } = useToast();

  const [entries, setEntries] = useState<CustomMenuEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<CustomMenuEntry | null>(null);

  const [form, setForm] = useState<AddCustomMenuInput>({
    scope: 'file',
    keyName: '',
    displayName: '',
    icon: '',
    command: '',
  });

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      setEntries(await listCustomMenus());
    } catch (err) {
      showToast({ type: 'error', title: moduleT('customMenu.loadFailed'), description: String(err) });
    } finally {
      setLoading(false);
    }
  }, [showToast, moduleT]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // 非当前页面只保留 state，不渲染 DOM（与右键菜单清理模块的约定一致）。
  if (!isPageActive) return null;

  const scopeLabel = (scope: MenuScope) => moduleT(
    scope === 'file' ? 'customMenu.scopeFile' : scope === 'directory' ? 'customMenu.scopeDirectory' : 'customMenu.scopeBackground'
  );

  const handleAdd = async () => {
    if (!form.displayName.trim() || !form.command.trim()) {
      showToast({ type: 'warning', title: moduleT('customMenu.formRequired') });
      return;
    }
    setBusy(true);
    try {
      await addCustomMenu({
        ...form,
        keyName: form.keyName.trim() || newKeyName(),
        displayName: form.displayName.trim(),
        icon: form.icon.trim(),
        command: form.command.trim(),
      });
      showToast({ type: 'success', title: moduleT('customMenu.added') });
      setForm({ scope: 'file', keyName: '', displayName: '', icon: '', command: '' });
      await refresh();
    } catch (err) {
      showToast({ type: 'error', title: moduleT('customMenu.addFailed'), description: String(err) });
    } finally {
      setBusy(false);
    }
  };

  const handleDelete = async () => {
    if (!pendingDelete) return;
    setBusy(true);
    try {
      await removeCustomMenu(pendingDelete.scope, pendingDelete.keyName);
      showToast({ type: 'success', title: moduleT('customMenu.removed') });
      setPendingDelete(null);
      await refresh();
    } catch (err) {
      showToast({ type: 'error', title: moduleT('customMenu.removeFailed'), description: String(err) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-start gap-2 rounded-xl border border-[var(--color-warning)]/30 bg-[var(--color-warning)]/10 px-4 py-3 text-xs text-[var(--color-warning)]">
        <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
        <span>{moduleT('customMenu.warning')}</span>
      </div>

      <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
        <div className="flex items-center justify-between">
          <h3 className="text-sm font-semibold text-[var(--text-primary)]">{moduleT('customMenu.addTitle')}</h3>
          <button
            type="button"
            onClick={() => void refresh()}
            className="inline-flex items-center gap-1 text-xs text-[var(--text-muted)] hover:text-[var(--brand-green)]"
          >
            <RefreshCw className="h-3.5 w-3.5" />{t('refresh')}
          </button>
        </div>

        <div className="mt-4 grid grid-cols-1 gap-3 md:grid-cols-2">
          <label className="flex flex-col gap-1">
            <span className="text-xs font-medium text-[var(--text-secondary)]">{moduleT('customMenu.scope')}</span>
            <select
              value={form.scope}
              onChange={e => setForm(prev => ({ ...prev, scope: e.target.value as MenuScope }))}
              className="rounded-lg border border-[var(--border-color)] bg-[var(--bg-main)] px-3 py-2 text-sm text-[var(--text-primary)]"
            >
              <option value="file">{scopeLabel('file')}</option>
              <option value="directory">{scopeLabel('directory')}</option>
              <option value="background">{scopeLabel('background')}</option>
            </select>
          </label>
          <label className="flex flex-col gap-1">
            <span className="text-xs font-medium text-[var(--text-secondary)]">{moduleT('customMenu.name')}</span>
            <input
              value={form.displayName}
              onChange={e => setForm(prev => ({ ...prev, displayName: e.target.value }))}
              placeholder={moduleT('customMenu.namePlaceholder')}
              className="rounded-lg border border-[var(--border-color)] bg-[var(--bg-main)] px-3 py-2 text-sm text-[var(--text-primary)] outline-none focus:border-[var(--brand-green)]"
            />
          </label>
          <label className="flex flex-col gap-1 md:col-span-2">
            <span className="text-xs font-medium text-[var(--text-secondary)]">{moduleT('customMenu.command')}</span>
            <input
              value={form.command}
              onChange={e => setForm(prev => ({ ...prev, command: e.target.value }))}
              placeholder={moduleT('customMenu.commandPlaceholder')}
              className="rounded-lg border border-[var(--border-color)] bg-[var(--bg-main)] px-3 py-2 font-mono text-sm text-[var(--text-primary)] outline-none focus:border-[var(--brand-green)]"
            />
            <span className="text-xs text-[var(--text-faint)]">{moduleT('customMenu.commandHint')}</span>
          </label>
          <label className="flex flex-col gap-1 md:col-span-2">
            <span className="text-xs font-medium text-[var(--text-secondary)]">{moduleT('customMenu.icon')}</span>
            <input
              value={form.icon}
              onChange={e => setForm(prev => ({ ...prev, icon: e.target.value }))}
              placeholder={moduleT('customMenu.iconPlaceholder')}
              className="rounded-lg border border-[var(--border-color)] bg-[var(--bg-main)] px-3 py-2 text-sm text-[var(--text-primary)] outline-none focus:border-[var(--brand-green)]"
            />
          </label>
        </div>

        <button
          type="button"
          disabled={busy}
          onClick={() => void handleAdd()}
          className="mt-4 inline-flex items-center gap-2 rounded-lg bg-[var(--brand-green)] px-4 py-2 text-sm font-medium text-white hover:opacity-90 disabled:opacity-50"
        >
          <Plus className="h-4 w-4" />{moduleT('customMenu.add')}
        </button>
      </div>

      <div className="glass-block rounded-xl border border-[var(--border-color)] bg-[var(--bg-main)] p-5">
        <h3 className="text-sm font-semibold text-[var(--text-primary)]">{moduleT('customMenu.listTitle')}</h3>
        {loading ? (
          <p className="mt-3 text-xs text-[var(--text-muted)]">{moduleT('customMenu.loading')}</p>
        ) : entries.length === 0 ? (
          <div className="mt-3">
            <EmptyState icon={ListPlus} title={moduleT('customMenu.noEntries')} description={moduleT('customMenu.noEntriesDesc')} compact />
          </div>
        ) : (
          <div className="mt-3 flex flex-col gap-2">
            {entries.map(entry => (
              <div key={`${entry.scope}-${entry.keyName}`} className="flex items-start justify-between gap-3 rounded-lg border border-[var(--border-color)] p-3">
                <div className="flex min-w-0 items-start gap-3">
                  <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-[var(--brand-green-10)]">
                    <MousePointerClick className="h-4 w-4 text-[var(--brand-green)]" />
                  </div>
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-2">
                      <p className="truncate text-sm font-medium text-[var(--text-primary)]">{entry.displayName}</p>
                      <span className="rounded-full bg-[var(--bg-hover)] px-2 py-0.5 text-[0.71rem] text-[var(--text-muted)]">{scopeLabel(entry.scope)}</span>
                    </div>
                    <p className="mt-1 break-all font-mono text-xs text-[var(--text-muted)]">{entry.command}</p>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => setPendingDelete(entry)}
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

      <ConfirmDialog
        isOpen={pendingDelete !== null}
        title={moduleT('customMenu.deleteTitle')}
        description={moduleT('customMenu.deleteDesc', { name: pendingDelete?.displayName ?? '' })}
        isDanger
        onConfirm={() => void handleDelete()}
        onCancel={() => setPendingDelete(null)}
      />
    </div>
  );
}
