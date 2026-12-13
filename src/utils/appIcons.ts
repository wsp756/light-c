// ============================================================================
// 进程名 → 友好应用名 + 图标标识
//
// Windows 没有公开 API 按进程枚举「应用真实图标与现代营销名称」，托盘面板里
// 拿到的只有 exe 文件名（firefox.exe、Weixin.exe…）。这里用一张知名应用映射表
// 把它们转成用户熟悉的名字与图形标识；未收录的进程用去后缀名 + 稳定配色的
// 首字母方块。零外部依赖、不读取 exe 资源，跨机器表现一致。
// ============================================================================

export interface AppIdentity {
  /** 展示用的友好名称 */
  label: string;
  /** 图标内容：优先 emoji，退化时取首字母 */
  glyph: string;
  /** 图标底色（CSS 颜色） */
  color: string;
}

interface AppRule {
  /** exe 名小写（不含 .exe） */
  match: string;
  label: string;
  glyph: string;
  color: string;
}

/**
 * 常见进程映射表。按进程名精确匹配；match 用小写、不含 .exe。
 * 图标用 emoji 是为了零依赖且跨平台一致，视觉上接近截图里的彩色应用图标。
 */
const RULES: AppRule[] = [
  // 浏览器
  { match: 'firefox', label: 'Firefox 浏览器', glyph: '🦊', color: '#ff7139' },
  { match: 'chrome', label: 'Google Chrome', glyph: '🌐', color: '#4285f4' },
  { match: 'msedge', label: 'Microsoft Edge', glyph: '🌐', color: '#0f7dc2' },
  { match: 'iexplore', label: 'Internet Explorer', glyph: '🌐', color: '#2979c4' },
  // 微信 / QQ
  { match: 'weixin', label: '微信', glyph: '💬', color: '#07c160' },
  { match: 'wechat', label: '微信', glyph: '💬', color: '#07c160' },
  { match: 'wechatbrowser', label: '微信', glyph: '💬', color: '#07c160' },
  { match: 'qq', label: 'QQ', glyph: '🐧', color: '#12b7f5' },
  { match: 'tim', label: 'TIM', glyph: '🐧', color: '#2a8dff' },
  { match: 'wxwork', label: '企业微信', glyph: '💼', color: '#2f7de1' },
  // 本应用
  { match: 'lightc', label: 'LightC', glyph: 'L', color: 'var(--brand-green)' },
  { match: 'workbuddy-app', label: 'WorkBuddy', glyph: 'W', color: '#7c6cf0' },
  { match: 'workbuddy', label: 'WorkBuddy', glyph: 'W', color: '#7c6cf0' },
  // 远程 / 系统工具
  { match: 'mstsc', label: '远程桌面连接', glyph: '🖥️', color: '#0a6fb8' },
  { match: 'syntpenh', label: 'Synaptics 触摸板', glyph: '🖱️', color: '#6b7280' },
  { match: 'sogouimebroker', label: '搜狗输入法', glyph: '搜', color: '#ff7a1a' },
  { match: 'sgimeguard', label: '搜狗输入法', glyph: '搜', color: '#ff7a1a' },
  { match: 'tortoiseproc', label: 'TortoiseSVN', glyph: '🐢', color: '#4a8b3a' },
  { match: 'dolby dax2', label: 'Dolby Access', glyph: '🔊', color: '#1f6fd0' },
  { match: 'dolbyaccess', label: 'Dolby Access', glyph: '🔊', color: '#1f6fd0' },
  { match: 'node', label: 'Node.js', glyph: '🟩', color: '#3c873a' },
  { match: 'rustc', label: 'Rust 编译器', glyph: '🦀', color: '#de6b32' },
  { match: 'dolby dax2', label: 'Dolby DAX2', glyph: '🔊', color: '#1f6fd0' },
  { match: 'argus', label: 'Argus', glyph: '🛡️', color: '#e05252' },
  { match: 'uu', label: 'UU 远程', glyph: '🚀', color: '#2563eb' },
  // 开发与办公
  { match: 'code', label: 'Visual Studio Code', glyph: '🆅', color: '#007acc' },
  { match: 'devenv', label: 'Visual Studio', glyph: '🆅', color: '#682c92' },
  { match: 'idea', label: 'IntelliJ IDEA', glyph: '🅸', color: '#e63535' },
  { match: 'pycharm', label: 'PyCharm', glyph: '🅿', color: '#21a366' },
  { match: 'explorer', label: '文件资源管理器', glyph: '📁', color: '#f2b01e' },
  { match: 'powershell', label: 'PowerShell', glyph: 'PS', color: '#5391fe' },
  { match: 'cmd', label: '命令提示符', glyph: '>_', color: '#3a3a3a' },
  { match: 'taskmgr', label: '任务管理器', glyph: '📊', color: '#4a90d9' },
];

/** 去掉 exe 后缀，得到用于匹配的进程基名。 */
function baseName(name: string): string {
  return name.replace(/\.exe$/i, '').trim();
}

/** 由字符串生成稳定的色相，让未知应用每次显示颜色一致。 */
function stableHue(text: string): number {
  let hash = 0;
  for (let i = 0; i < text.length; i += 1) {
    hash = (hash * 31 + text.charCodeAt(i)) | 0;
  }
  return Math.abs(hash) % 360;
}

/**
 * 解析进程名为可展示的应用身份。
 * 命中映射表用预置的名称/图标/配色；否则用去后缀名 + 首字母方块 + 稳定配色。
 */
export function processIdentity(name: string): AppIdentity {
  const base = baseName(name);
  const lower = base.toLowerCase();
  const rule = RULES.find((item) => item.match === lower);
  if (rule) {
    return { label: rule.label, glyph: rule.glyph, color: rule.color };
  }
  return {
    label: base || name,
    glyph: base.slice(0, 1).toUpperCase() || '?',
    color: `hsl(${stableHue(lower)} 60% 45%)`,
  };
}
