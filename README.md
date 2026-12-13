# copyR

**Pure Rust, Pure Wayland, Zero-X11** minimalist replacement for [CopyQ](https://github.com/hluk/CopyQ).

`copyR` 完整复刻 CopyQ 日常最高频的四大核心能力——**剪贴板图文历史记录、CopyQ 一致快捷键与配置界面、原生截图选区（`ScreenshotRectWidget` / `screenshotSelect()`）以及截图自动进入剪贴板与历史**，彻底移除 X11/XWayland、Qt5 重型运行时与冗余插件生态，专为 Wayfire / wlroots 等现代纯 Wayland 桌面打造。

- **4.5 MiB** 单一 Release 二进制，动态库仅链接 `libc` / `libm` / `libgcc_s` / `libxkbcommon`（**零 `libX11` / `libxcb` / Qt / GTK**）
- **6.57 MiB** 后台静默内存（同机原版 Qt5 CopyQ 约 277 MiB，降低 ~42×），**0.000%** 静默 CPU 占用
- **39 ms** 冷启动、**15.8 ms** `Alt+S` 快捷历史菜单响应、**108–157 ms** 3K（`2880×1920 @ 1.5×` HiDPI）原生截图入库
- 完整纯函数式架构与严格单文件 `<= 400` 行约束，详见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)、[docs/ACCEPTANCE.md](docs/ACCEPTANCE.md)、[docs/BENCHMARK.md](docs/BENCHMARK.md)

---

## 1. 功能边界（保留 vs 刻意精简）

| 维度 | 完整保留 / 兼容 CopyQ | 刻意精简（不做） |
|---|---|---|
| **剪贴板历史** | 文本 + PNG 图片/截图记录、SHA-256 去重置顶、Pin 防淘汰、`max_items` 上限、暂停/恢复监控、源进程退出后保持剪贴板、敏感密码提示自动跳过 | 多标签页树结构、HTML 富文本编辑器、外部目录同步（`itemsync`）、GPG 加密插件 |
| **原生截图** | 仿 CopyQ `ScreenshotRectWidget` 交互式选区（十字准星、暗化背景+高亮选区、黑白双层描边、实时 `W×H` 徽标）、全屏截图、1.5×/2× HiDPI 物理像素精准裁切、截图自动同步剪贴板与历史（防回声双记） | 涂鸦/马赛克/贴纸标注编辑器 |
| **快捷键与配置** | 18 项应用内快捷键 + 11 项全局快捷键、3 标签偏好设置窗口（`Ctrl+P`）、按键录制弹窗、同作用域冲突检测、一键导入 `~/.config/copyq/`、Wayfire `wayfire.ini` 托管区块热同步 | QtScript / JS 脚本引擎、自定义命令对话框（`F6`）、进程管理器、FakeVim、自定义 CSS 主题 |
| **交互与托盘** | 主窗口打字即搜、中文 IME（`zwp_text_input_v3`）、`F2`/`Ctrl+N` 内联编辑、`F7` 宽/窄屏自适应预览（含 1:1 像素缩放与另存 PNG）、`F4`/`Ctrl+Shift+C` 详情弹窗、`Alt+S` 无边框极速菜单、SNI + DBusMenu 常驻托盘（兼容 `m0-panel`） | X11 / XWayland 兼容层 |

---

## 2. CopyQ 快捷键完整对照表

### 2.1 全局快捷键（通过 Wayfire 托管块或 XDG Portal 触发）

| 动作 | 默认快捷键 | CLI 命令 | 说明 |
|---|---|---|---|
| 快捷历史弹窗 | `Alt+S` | `copyr menu` | 无边框悬浮菜单，`1..9` 一键回贴 |
| 显示/隐藏主窗口 | `Super+V` | `copyr toggle` | 切换 CopyQ 风格主历史窗口 |
| 交互式区域截图 | `Ctrl+Alt+A` | `copyr screenshot` | 选区截图 → 自动写入剪贴板与历史顶部 |
| 全屏截图 | （可配置） | `copyr screenshot --full` | 全屏捕获 → 自动写入剪贴板与历史顶部 |
| 鼠标处显示窗口 | （可配置） | `copyr show-at-cursor` | 呼出主窗口 |
| 复制下一条 / 上一条 | （可配置） | `copyr next` / `copyr previous` | 顺序步进复制历史 |
| 粘贴下一条 / 上一条 | （可配置） | `copyr paste-next` / `copyr paste-previous` | 步进复制并自动回贴 |
| 粘贴纯文本 | （可配置） | `copyr paste-plain` | 剥离格式以纯文本回贴 |
| 暂停/恢复剪贴板记录 | （可配置） | `copyr toggle-storing` | 切换监控并实时更新托盘图标 |

### 2.2 主窗口与应用内快捷键

| 动作 | 默认快捷键 | 说明 |
|---|---|---|
| 激活并粘贴 | `Enter` / 双击 | 写回 Wayland 剪贴板、按配置隐藏窗口并自动回贴（终端自动 `Ctrl+Shift+V`，普通窗口 `Ctrl+V`） |
| 快速选择前 9 条 | `1` – `9` | 列表态直接激活对应条目 |
| 即时增量搜索 | 直接打字 / `Ctrl+F` | 支持中文、英文、分辨率（如 `2880x1920`）、`截图` |
| 清空搜索 / 隐藏窗口 | `Esc` | 优先级：关闭弹窗 → 关闭菜单 → 放弃编辑 → 清空过滤 → 隐藏窗口 |
| 复制 / 粘贴为新项 | `Ctrl+C` / `Ctrl+V` | 复制选中项（多选自动拼接） |
| 删除条目 | `Del` | 删除选中非置顶项 |
| 新建 / 原地编辑文本 | `Ctrl+N` / `F2` | 多行编辑，`F2` 或 `Ctrl+Enter` 保存落盘 |
| 切换大图/全文预览 | `F7` | 宽屏右侧分栏、窄窗底部折叠；图片支持适应窗口 / `1:1` 像素切换与另存 PNG |
| 条目详情 / 当前剪贴板 | `F4` / `Ctrl+Shift+C` | 查看 MIME、SHA-256 短摘要、尺寸/体积、时间与来源 |
| 置顶保护 | `Alt+P` | 防止达到 `max_items` 时被自动淘汰 |
| 移动排序 | `Ctrl+Up` / `Ctrl+Down` / `Ctrl+Home` / `Ctrl+End` | 上移、下移、置顶、置底 |
| 暂停/恢复记录 | `Ctrl+Shift+X` | 同步刷新托盘图标 |
| 上下文菜单 | 右键 / `Shift+F10` | 激活、复制、置顶、编辑/另存 PNG、移到顶部、删除 |
| 偏好与快捷键设置 | `Ctrl+P` | 3 标签可视化设置、按键录制、冲突标红与 Wayfire 同步 |
| 退出守护进程 | `Ctrl+Q` | 优雅关闭剪贴板监听、SNI 托盘与 IPC |

### 2.3 截图选区快捷键
- **左键拖拽**：框选任意方向区域，释放即完成捕获（同时写入剪贴板与历史顶部）
- **右键点击 / `Esc` / 任意按键 / 微小点击（`< 4px`）**：安全取消截屏

---

## 3. 纯 Wayland 协议栈清单（零 X11）

| 功能域 | 使用的原生 Wayland / D-Bus 协议 |
|---|---|
| 剪贴板监听与接管 | `ext_data_control_v1`（优先） / `zwlr_data_control_v1`（回退） |
| 屏幕画面捕获 | `ext_image_copy_capture_v1` + `ext_output_image_capture_source_manager_v1`（优先） / `zwlr_screencopy_v1`（回退） + `zxdg_output_v1` |
| 截图选区与 `Alt+S` 弹窗 | `zwlr_layer_shell_v1` + `wp_viewporter` + `wp_cursor_shape_v1` |
| 主窗口与偏好设置 UI | `xdg_wm_base` + `zxdg_decoration_manager_v1` + `wp_fractional_scale_v1` + `wp_viewporter` + `zwp_text_input_v3`（中文 IME） + `tiny-skia` / `fontdb` / `ab_glyph` |
| 自动回贴目标感知与注入 | `zwlr_foreign_toplevel_manager_v1` + `zwp_virtual_keyboard_v1`（最小 XKB v1 keymap） |
| 系统托盘 | D-Bus `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu`（`zbus`，原生兼容 `m0-panel`） |

---

## 4. 安装与从 CopyQ 平滑迁移

### 4.1 构建与安装
```bash
# 安装 release 二进制至 ~/.local/bin/copyr，以及 .desktop 启动器与 SVG 图标
./scripts/install.sh

# 如需同时安装 systemd user service（可选）：
./scripts/install.sh --systemd
```

### 4.2 从 CopyQ 一键平滑迁移（支持演练与一键回退）
```bash
# 1. 仅演练：预览导入的 config.toml、Wayfire 托管块与冲突检查（不改任何文件）
./scripts/migrate-from-copyq.sh --dry-run

# 2. 正式迁移：导入 ~/.config/copyq/ -> ~/.config/copyr/config.toml，
#    自动备份 ~/.config/wayfire.ini 并切换自启动与快捷键至 copyR
./scripts/migrate-from-copyq.sh --apply

# 3. 如需随时恢复原版 CopyQ：
./scripts/migrate-from-copyq.sh --rollback
```

### 4.3 常用 CLI 命令
```bash
copyr                       # 启动单实例后台守护进程（若已运行则唤起主窗口）
copyr toggle                # 显示/隐藏主窗口
copyr menu                  # 呼出 Alt+S 快捷历史弹窗
copyr screenshot            # 交互式区域截图（自动入库并复制）
copyr screenshot --full     # 全屏截图（自动入库并复制）
copyr list --limit 20       # 查看最近 20 条历史
copyr read 0                # 读取第 0 条文本或图片元信息
copyr select 0              # 将第 0 条写回系统剪贴板
copyr disable / enable      # 暂停 / 恢复剪贴板监控
copyr import-copyq --dry-run # 预览内置 CopyQ 配置导入器结果
copyr exit                  # 优雅退出后台守护进程
```

---

## 5. 本地校验、E2E 验收与压测
```bash
./scripts/check.sh       # Headless 全量门禁：文件<=400行、零X11、fmt、clippy -D warnings、73 项单测
./scripts/e2e_verify.sh  # 纯 Wayland 实机隔离端到端验收（不污染日常数据）
./scripts/bench.sh       # Release 体积、冷启动、静默 CPU/RSS、FD/SHM 泄漏与千次压测
```
