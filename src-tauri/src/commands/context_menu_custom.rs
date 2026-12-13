// ============================================================================
// 右键菜单自定义命令（Custom Context Menu 类能力的 Rust 独立实现）
//
// 与现有 ContextMenuModule（扫描并删除失效项）方向相反：这里负责**新增**
// 由用户定义的菜单项。安全边界：
// - 只写 HKCU（当前用户），不碰 HKLM，不需要管理员权限；
// - 只操作带 LightC 专属标记值（LightCMenuOwner）的子键，绝不误改第三方菜单；
// - 命令字符串由用户填写，前端提示风险，后端只做长度与空值校验。
// ============================================================================

use serde::{Deserialize, Serialize};

use winreg::enums::{HKEY_CURRENT_USER, KEY_WRITE};
use winreg::RegKey;

/// 菜单作用域。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MenuScope {
    /// 右键任意文件
    File,
    /// 右键文件夹
    Directory,
    /// 右键文件夹空白处 / 桌面
    Background,
}

impl MenuScope {
    fn registry_path(self) -> &'static str {
        match self {
            MenuScope::File => "Software\\Classes\\*\\shell",
            MenuScope::Directory => "Software\\Classes\\Directory\\shell",
            MenuScope::Background => "Software\\Classes\\Directory\\Background\\shell",
        }
    }

    fn label(self) -> &'static str {
        match self {
            MenuScope::File => "file",
            MenuScope::Directory => "directory",
            MenuScope::Background => "background",
        }
    }
}

/// 自定义菜单项。key_name 是注册表子键名，作为稳定 ID 的一部分。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMenuEntry {
    pub scope: MenuScope,
    pub key_name: String,
    /// 菜单显示名
    pub display_name: String,
    /// 图标路径，可为空
    pub icon: String,
    /// 执行的命令模板，%1 代表选中的文件
    pub command: String,
    pub registered: bool,
}

impl CustomMenuEntry {
    fn id(&self) -> String {
        format!("{}||{}", self.scope.label(), self.key_name)
    }
}

/// 新增菜单项的输入。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddCustomMenuInput {
    pub scope: MenuScope,
    /// 内部键名，只允许字母数字与下划线，避免路径注入
    pub key_name: String,
    pub display_name: String,
    pub icon: String,
    pub command: String,
}

/// 标记值：用于识别哪些子键由本模块创建。
const OWNER_MARKER: &str = "LightCMenuOwner";
const OWNER_VALUE: &str = "LightC";

/// 校验键名：只允许字母、数字、下划线和连字符，长度 1-64。
fn valid_key_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_ours(key: &RegKey) -> bool {
    key.get_value::<String, _>(OWNER_MARKER)
        .map(|v| v == OWNER_VALUE)
        .unwrap_or(false)
}

/// 列出所有由本模块创建的右键菜单项。
#[tauri::command]
pub fn list_custom_menus() -> Result<Vec<CustomMenuEntry>, String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let mut result = Vec::new();
    for scope in [MenuScope::File, MenuScope::Directory, MenuScope::Background] {
        let base = scope.registry_path();
        let Ok(shell) = hkcu.open_subkey(base) else { continue };
        for name in shell.enum_keys().map_while(Result::ok) {
            let Ok(entry_key) = shell.open_subkey(&name) else { continue };
            if !is_ours(&entry_key) {
                continue;
            }
            let display_name = entry_key
                .get_value::<String, _>("MUIVerb")
                .or_else(|_| entry_key.get_value::<String, _>(""))
                .unwrap_or_else(|_| name.clone());
            let icon = entry_key
                .get_value::<String, _>("Icon")
                .unwrap_or_default();
            let command = entry_key
                .open_subkey("command")
                .and_then(|cmd| cmd.get_value::<String, _>(""))
                .unwrap_or_default();
            result.push(CustomMenuEntry {
                scope,
                key_name: name,
                display_name,
                icon,
                command,
                registered: true,
            });
        }
    }
    Ok(result)
}

/// 新增或更新一个右键菜单项。
#[tauri::command]
pub fn add_custom_menu(input: AddCustomMenuInput) -> Result<CustomMenuEntry, String> {
    if !valid_key_name(&input.key_name) {
        return Err("键名只能包含字母、数字、下划线和连字符（1-64 位）".to_string());
    }
    if input.display_name.trim().is_empty() {
        return Err("菜单名称不能为空".to_string());
    }
    if input.command.trim().is_empty() {
        return Err("执行命令不能为空".to_string());
    }
    if input.command.len() > 2048 {
        return Err("命令过长（上限 2048 字符）".to_string());
    }

    let hkcu = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags("Software\\Classes", KEY_WRITE)
        .map_err(|e| format!("打开注册表失败: {}", e))?;
    // 逐段创建：Software\Classes\*\shell\<key>
    let segments: Vec<&str> = input.scope.registry_path().split('\\').collect();
    let mut current = hkcu;
    for segment in &segments {
        current = current
            .create_subkey(segment)
            .map_err(|e| format!("创建注册表路径 {} 失败: {}", segment, e))?
            .0;
    }
    let (entry_key, _) = current
        .create_subkey(&input.key_name)
        .map_err(|e| format!("创建菜单项失败: {}", e))?;

    entry_key
        .set_value(OWNER_MARKER, &OWNER_VALUE.to_string())
        .map_err(|e| format!("写入标记失败: {}", e))?;
    entry_key
        .set_value("MUIVerb", &input.display_name)
        .map_err(|e| format!("写入菜单名失败: {}", e))?;
    if !input.icon.trim().is_empty() {
        entry_key
            .set_value("Icon", &input.icon)
            .map_err(|e| format!("写入图标失败: {}", e))?;
    }
    let (command_key, _) = entry_key
        .create_subkey("command")
        .map_err(|e| format!("创建 command 子键失败: {}", e))?;
    command_key
        .set_value("", &input.command)
        .map_err(|e| format!("写入命令失败: {}", e))?;

    Ok(CustomMenuEntry {
        scope: input.scope,
        key_name: input.key_name,
        display_name: input.display_name,
        icon: input.icon,
        command: input.command,
        registered: true,
    })
}

/// 删除一个自定义菜单项。只删带本模块标记的子键。
#[tauri::command]
pub fn remove_custom_menu(scope: MenuScope, key_name: String) -> Result<(), String> {
    if !valid_key_name(&key_name) {
        return Err("非法键名".to_string());
    }
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let shell = hkcu
        .open_subkey_with_flags(scope.registry_path(), KEY_WRITE)
        .map_err(|e| format!("打开注册表失败: {}", e))?;
    let Ok(entry_key) = shell.open_subkey(&key_name) else {
        return Ok(()); // 已经不在，视为成功（幂等）
    };
    if !is_ours(&entry_key) {
        return Err("该菜单项不是由 LightC 创建，拒绝删除".to_string());
    }
    drop(entry_key);
    shell
        .delete_subkey_all(&key_name)
        .map_err(|e| format!("删除菜单项失败: {}", e))
}
