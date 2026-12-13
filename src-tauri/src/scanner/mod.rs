// ============================================================================
// 扫描器模块 - 负责扫描Windows系统中的垃圾文件
// ============================================================================

pub(crate) mod big_files;
pub(crate) mod big_files_engine;
mod categories;
mod context_menu;
pub(crate) mod deep_junk;
pub(crate) mod empty_folders;
mod file_info;
mod hotspot;
mod installed_apps;
pub(crate) mod portable_apps;
pub(crate) mod hotspot_engine;
pub(crate) mod leftover_whitelist;
mod leftovers;
mod recycle_bin;
mod registry;
mod registry_scoring;
mod scan_engine;
pub(crate) mod shell_icons;
mod ai_tool_cleaner;
mod social_scanner;

pub use categories::*;
pub use context_menu::*;
pub use file_info::*;
pub use hotspot::*;
pub use installed_apps::*;
pub use portable_apps::*;
pub use leftovers::*;
pub use registry::*;
pub use scan_engine::*;
pub use shell_icons::*;
pub use ai_tool_cleaner::*;
pub use social_scanner::*;
