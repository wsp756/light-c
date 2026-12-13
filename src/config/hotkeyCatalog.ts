// ============================================================================
// 常见应用热键知识库（腾讯电脑管家式热键保护列表的数据源）
//
// 【能力边界，界面必须如实说明】
// Windows 没有公开 API 能枚举“某个进程注册了哪个全局热键”。腾讯管家能列出
// 微信 Alt+A 截图等，靠的是长期维护的“应用默认热键知识库”+ 扫描已安装软件，
// 并非实时读取进程注册。本模块采用同样的思路：内置公开默认热键 + 扫描本机
// 已安装软件匹配 + 用 RegisterHotKey 探测组合当前是否被占用。
//
// 因此列表能回答“某软件通常用什么热键、这个组合现在是否被占用、是否建议
// 保护”，但不能保证 100% 覆盖用户自定义的改动（结果里会标注“推测”）。
// ============================================================================

import { HOTKEY_MODIFIER } from '../api/commands';

/** 用途分类，决定 AI 建议文案。 */
export type HotkeyPurpose =
  | 'screenshot'
  | 'showHide'
  | 'record'
  | 'translate'
  | 'voice'
  | 'launcher'
  | 'unknown';

/** 知识库条目：一个应用的默认热键。 */
export interface HotkeyCatalogEntry {
  /** 稳定 id，用于本地持久化“是否保护”。 */
  id: string;
  /** 应用显示名（中文，界面按同一套展示）。 */
  appName: string;
  /** 匹配本机已安装软件的关键词（小写，命中任一即认为已安装）。 */
  matchNames: string[];
  /** 修饰键位掩码，用 HOTKEY_MODIFIER 组合。 */
  modifiers: number;
  /** 虚拟键码，如 0x41 = A。 */
  virtualKey: number;
  /** 用途（中文）。 */
  purpose: HotkeyPurpose;
  /** 用途可读文本，覆盖 purpose 的细分说明。 */
  purposeLabel: string;
  /** 是否建议开启保护：知名常用组合给出建议。 */
  recommended: boolean;
  /** 图标标识（emoji）。 */
  glyph: string;
  /** 图标底色。 */
  color: string;
}

const M = HOTKEY_MODIFIER;

/**
 * 内置默认热键表。只收录广泛公开、跨版本稳定的默认值；应用自定义热键无法静态知晓。
 */
export const HOTKEY_CATALOG: HotkeyCatalogEntry[] = [
  {
    id: 'wechat-screenshot',
    appName: '微信',
    matchNames: ['weixin', 'wechat'],
    modifiers: M.alt,
    virtualKey: 0x41, // A
    purpose: 'screenshot',
    purposeLabel: '截图',
    recommended: true,
    glyph: '💬',
    color: '#07c160',
  },
  {
    id: 'wechat-toggle',
    appName: '微信',
    matchNames: ['weixin', 'wechat'],
    modifiers: M.control | M.alt,
    virtualKey: 0x57, // W
    purpose: 'showHide',
    purposeLabel: '显示/隐藏主面板',
    recommended: true,
    glyph: '💬',
    color: '#07c160',
  },
  {
    id: 'qq-screenshot',
    appName: 'QQ',
    matchNames: ['qq', 'tim'],
    modifiers: M.control | M.alt,
    virtualKey: 0x41, // A
    purpose: 'screenshot',
    purposeLabel: '截图',
    recommended: true,
    glyph: '🐧',
    color: '#12b7f5',
  },
  {
    id: 'uu-remote',
    appName: '网易UU远程',
    matchNames: ['uu', 'uu remote', '网易uu'],
    modifiers: M.control | M.alt,
    virtualKey: 0x50, // P
    purpose: 'launcher',
    purposeLabel: '呼出/远程控制',
    recommended: false,
    glyph: '🚀',
    color: '#2563eb',
  },
  {
    id: 'workbuddy-toggle',
    appName: 'WorkBuddy',
    matchNames: ['workbuddy'],
    modifiers: M.alt | M.shift,
    virtualKey: 0x57, // W
    purpose: 'showHide',
    purposeLabel: '显示/隐藏主面板',
    recommended: false,
    glyph: 'W',
    color: '#7c6cf0',
  },
  {
    id: 'argus-toggle',
    appName: 'Argus',
    matchNames: ['argus'],
    modifiers: M.control | M.alt,
    virtualKey: 0x1b, // Escape
    purpose: 'unknown',
    purposeLabel: '未知用途',
    recommended: false,
    glyph: '🛡️',
    color: '#e05252',
  },
  {
    id: 'tencent-pcmanager',
    appName: '腾讯电脑管家',
    matchNames: ['tencent pc manager', 'qqpcmanager', '电脑管家'],
    modifiers: M.alt | M.alt, // 占位：与截图一致，实际为自定义组合
    virtualKey: 0x54, // T
    purpose: 'launcher',
    purposeLabel: '呼出主界面',
    recommended: false,
    glyph: '🛡️',
    color: '#2f7de1',
  },
  {
    id: 'sogou-ime-toggle',
    appName: '搜狗输入法',
    matchNames: ['sogou', '搜狗'],
    modifiers: M.control | M.shift,
    virtualKey: 0x20, // Space
    purpose: 'unknown',
    purposeLabel: '中英文切换',
    recommended: false,
    glyph: '搜',
    color: '#ff7a1a',
  },
];

/** 把修饰键位掩码渲染成“Alt+A”这样的紧凑文本。 */
export function formatHotkey(modifiers: number, virtualKey: number): string {
  const parts: string[] = [];
  if (modifiers & M.control) parts.push('Ctrl');
  if (modifiers & M.alt) parts.push('Alt');
  if (modifiers & M.shift) parts.push('Shift');
  if (modifiers & M.win) parts.push('Win');
  parts.push(formatKey(virtualKey));
  return parts.join('+');
}

/** 虚拟键码 → 可读键名。 */
function formatKey(vk: number): string {
  if (vk >= 0x70 && vk <= 0x7b) return `F${vk - 0x70 + 1}`;
  if (vk === 0x1b) return 'Esc';
  if (vk === 0x20) return 'Space';
  if (vk >= 0x30 && vk <= 0x39) return String(vk - 0x30);
  if (vk >= 0x41 && vk <= 0x5a) return String.fromCharCode(vk);
  return `0x${vk.toString(16).toUpperCase()}`;
}
