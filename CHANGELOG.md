# Changelog

English is the default changelog. See [简体中文](CHANGELOG-zh.md).

Older release notes live on the [GitHub Releases page](https://github.com/evanlau/LightC/releases).

## v2.20.0

- Portable app scanning upgraded to automatic discovery (modeled on Bulk Crap Uninstaller's DirectoryFactory): one-click scan of Program Files, common portable folders, custom repositories inferred from registered apps, and all fixed drives — no folder selection needed. Unregistered apps are recognized by directory structure and executable signatures (binary subdirectories, exe-count ceiling, smart main-executable pick, PE version resources for names), with an option to include removable drives. Manual folder selection is kept.
- Added a "Portable apps" tab in software uninstall: choose a container folder to discover green/portable apps not registered in the registry, then directly delete the program folder and related user data (no quarantine).

- Fixed "Open install folder" in software uninstall showing no directory when the registry has no InstallLocation: the real folder is now inferred from the icon path, install source, or uninstall command.

- Fixed the uninstaller context menu not following the mouse: it now renders at the document root and is clamped to its measured size, avoiding offsets left by page-enter transforms. The list's "Uninstall" button now defaults to force uninstall.
- Junk Clean gained "Empty folders": scans empty directories under common user folders and temp directories, with selectable cleanup. Each folder is re-checked before deletion to still be empty and in an allowed location, and removed non-recursively, so newly added content is never deleted.
- The floating quick-boost panel now shows "Memory / CPU" details when you hover a process row (CPU is measured from two samples, matching Task Manager's percentage basis).
- The uninstaller list gained a right-click menu: open install folder, normal uninstall (runs the official uninstaller), and force uninstall (official uninstall first, then permanently deletes matched registry keys, user folders and temp files after item-by-item confirmation - no quarantine, no undo, and the heuristic limits are stated honestly).
- Custom context menus are now a tab inside "Context Menu Cleaner" instead of a separate sidebar entry.

- Real app icons: the quick-boost panel, hotkey list and uninstaller now extract real icons from exe files (Shell icon API) instead of emoji/letter placeholders, with a graceful fallback to built-in marks when extraction fails.
- PC-manager-style "add to blocklist" when deleting a hotkey: when checked, LightC reserves the combo to block re-registration (Windows cannot directly unregister another process's hotkey, so an occupancy approach is used, effective only while LightC runs - clearly stated in the UI).
- The uninstaller gained sortable columns (name/source/size/install date) and short software descriptions (from the registry or publisher info).
- Fixed "minimize to tray" not working: added the missing window-hide permission, so minimizing now truly hides into the tray instead of falling back to a normal taskbar minimize.
- The floating quick-boost panel now shows app icons and friendly names (WeChat, Firefox, Remote Desktop, etc. are recognized) and auto-dismisses when you click outside it.
- Redesigned hotkey detection into a PC-manager-style app hotkey list: scans installed apps against a catalog of common default hotkeys and shows app/combination/purpose/AI suggestion/protection toggle plus tamper alerts; limits are stated honestly (based on a default catalog + occupancy probing, not live process registration, and it does not modify the software's own shortcuts).
- Added memory management and a taskbar monitor: watch memory usage in real time and clear caches with one click; minimize into the tray to see usage on the icon, single-click for a floating quick-boost panel (select processes and boost without opening the main window), and double-click to clean memory.
- Added a "when closing the main window" setting: choose to ask every time, minimize to the system tray, or exit the app, governing both the close button and Alt+F4.
- The memory page now lists processes: sorted by usage, select to end them and reclaim memory; single-click expands details, double-click releases directly, and critical system processes are protected.
- Added popup blocking: smart-scan installed apps to generate candidate rules with no manual keyword crafting; auto rules only target popups with promo keywords so normal windows are never closed, and each rule shows its block count. Manual title/class rules are still supported.
- Added hotkey detection and custom context menus: check shortcut conflicts and add or remove your own right-click entries.
- Context menu cleanup now supports disable/enable: turn an entry off and enable it back anytime instead of only deleting it; protected items you can't select can be hidden with one toggle.
- Added an uninstaller: scan installed apps and run their official uninstallers; the list can be filtered by all / unpopular / recently installed / rarely used / large / Windows apps, showing install source, size and install date. Leftovers go to quarantine first, where you can restore or permanently remove them.

## v2.19.4

- Fixed the app closing without reopening after a restart with administrator rights.
- When an automatic update doesn't take effect, the app now says so and offers both the cloud drive and the official website instead of looping on the same prompt.

## v2.19.3

- The deleting and finished screens are redesigned, lists use rounded cards, and checkboxes look the same everywhere.
- Deep scans are faster, long AI replies don't stutter, and glass effects cost less on low-spec machines.
- Window size is remembered and the splash no longer jumps; double-clicking the icon keeps a single window.
- The sidebar author link is now a More tools dialog with one-click cloud-drive downloads.

## v2.19.2

- AI tool cleanup: caches and logs from more agent CLIs are now found (including leftovers from Codex updates), and every cache directory gets a one-click ask-the-assistant button. Model storage no longer misses small shards of sharded models or misattributes custom directories to ComfyUI.
- System cleanup is steadier: removed shell icon entries stay in the list for restore or unlock with admin hints up front, registry leftovers of the same program are backed up and removed together, and system slimming fixes cover hibernation detection, localized buttons and a cleanup that no longer spins forever.
- Update failures now show a friendly explanation instead of a raw error, with a one-click link to download the latest installer from the author's cloud drive.
- Disk analysis is more reliable: large-folder and disk-change totals are consistent and complete, snapshots save more safely, and a corrupted old snapshot no longer blocks scans. Emptying a folder re-checks protected system paths on the backend, and when the scan falls back to the slower directory walk it says so and notes that only the first few levels are counted.

## v2.19.1

- Fixes old-style QQ accounts being missed when their data sits next to new-style QQ data.
- Social app cleanup no longer pre-ticks transfer files marked "clean with care", so documents kept only inside a chat app can't be deleted by accident.
- AI assistant: several read-lookup fixes and a searchable model dropdown; the Settings entry loses its Beta tag and "Test connection" becomes "Fetch models".
- Liquid glass and wallpaper polish: a richer glass material that looks better over wallpapers in both themes, full-window wallpaper support without liquid glass, and the app logo as the chat avatar.

## v2.19.0

- New background wallpaper: pick any image from your computer as the background, with fill, fit, and original-size modes, plus separate clarity for light and dark themes.
- The app now always uses the sidebar layout, with every feature in the left menu — closer to a classic desktop app. The old layout switcher is gone.
- The liquid glass sidebar and top bar look more like glass, and numbers and descriptions in the top bar are much easier to read in dark mode.
- Local models no longer require an API key: on-device services such as Ollama work as-is, even behind a proxy.
