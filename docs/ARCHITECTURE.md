# copyR 架构与功能边界规范

`copyR` 是参考 [`hluk/CopyQ`](https://github.com/hluk/CopyQ) 设计的 **100% 纯 Rust、100% 纯 Wayland（零 X11 依赖）** 极简剪贴板历史、快捷键配置、原生截屏与区域/全屏截视频（MP4）工具。

## 1. 功能对齐矩阵与显式裁剪边界

### 必须对齐的核心能力
| 能力域 | 对齐目标（CopyQ 参考 + 录屏增强） | copyR 实现要点 |
|---|---|---|
| 剪贴板记录与历史 | 单主列表持久化、`max_items = 200`、重复去重置顶（`move = true`）、Pin 免淘汰、源应用退出接管、暂停/恢复记录（`Ctrl+Shift+X`） | `ext_data_control_manager_v1` / `zwlr_data_control_manager_v1` + SQLite WAL + 内容寻址 PNG/缩略图 Blob + `text/uri-list` MP4 文件剪贴板 |
| 粘贴板记录截图与视频 | `image/png` 等图片与 MP4 录屏自动入库、首帧缩略图预览、`F7` 预览、一键复写回贴与 `xdg-open` 播放 | 自身截图/录屏与外部工具（`grim`/`slurp`/浏览器/微信复制图片）统一按内容摘要去重并零回声抑制 |
| 原生选区截图与截视频 | 复刻 CopyQ `ScreenshotRectWidget` 交互式选区（冻结全屏 + 十字准星 + 双线反色选框，录屏模式红框 + `REC W×H` 徽标），支持 `-g` 固定区域与全屏录制 | `ext_image_copy_capture_manager_v1` / `zwlr_screencopy_manager_v1` + `zwlr_layer_shell_v1` 选区/不抢焦点 HUD + 多后端流式 H.264/MP4 编码（`ffmpeg` / `gstreamer` / 纯 Rust `I_PCM` 兜底） |
| 相同快捷键体系 | 应用内快捷键（18 项）+ 全局快捷键（13 项，含 `Alt+S`/`Super+V`/`Ctrl+Alt+A`/`Ctrl+Alt+R`） | `copyr-hotkeys` 规范按键模型 + `copyr-ipc` 单实例 CLI + Wayfire `wayfire.ini` 托管区块热同步 + XDG Portal 适配 |
| 快捷键与录屏配置界面 | 复刻 CopyQ `ShortcutsWidget` + `ShortcutDialog`（应用内/全局双分组、过滤、按键录制、多键绑定、冲突检测、恢复默认）及 `[video]` 录屏参数 | TOML 原子落盘（含 `[video]` 向后兼容默认值）+ 一键导入 `~/.config/copyq/copyq.conf` 与 `copyq-commands.ini` |

### 显式简化与裁剪清单（禁止引入）
- **零 X11 依赖**：不实现任何 X11 / XFixes / XTest / XGrabKey / XShm / XWayland 后端，禁止 `x11rb`、`x11-dl`、`xcb`、`arboard` 等依赖进入依赖树。
- **不做脚本与插件体系**：不实现 JS/QtScript 引擎（`copyq:` eval）、自定义命令系统（`F6`）、进程管理器（`Ctrl+Shift+Z`）、GPG 加密、FakeVim、目录同步（`itemsync`）、外部动作对话框。
- **不做多标签树与重型编辑**：专注单一主历史列表 + 轻量 Pin 置顶，不做多标签页/标签树、富文本 HTML 编辑器、CSS 主题引擎。

## 2. 纯 Wayland 协议栈

| 场景 | 首选协议 | 回退协议 |
|---|---|---|
| 后台剪贴板监控与接管 | `ext_data_control_manager_v1` | `zwlr_data_control_manager_v1` |
| 屏幕帧捕获与连续视频流 | `ext_image_copy_capture_manager_v1` | `zwlr_screencopy_manager_v1` |
| 冻结选区浮层 / 录屏 HUD / 快捷菜单 | `zwlr_layer_shell_v1` + `wp_viewporter` | `xdg_wm_base`（仅主窗口） |
| 激活条目自动回贴 | `zwp_virtual_keyboard_manager_v1` + `zwlr_foreign_toplevel_manager_v1` | 仅写剪贴板（关闭 `activate_pastes`） |
| HiDPI 与光标/输入法 | `wp_fractional_scale_manager_v1` + `wp_cursor_shape_manager_v1` + `zwp_text_input_v3` | `wl_output` 整数缩放 |
| 全局快捷键 | Wayfire `~/.config/wayfire.ini` 托管块 + `copyr-ipc` | `org.freedesktop.portal.GlobalShortcuts` |
| 系统托盘 | `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu` (`zbus`) | — |

## 3. Workspace Crate 划分与无环依赖图

```text
copyr-app
 ├── copyr-ui ──┬── copyr-core
 │              ├── copyr-config
 │              └── copyr-hotkeys
 ├── copyr-video ──┬── copyr-screenshot ── copyr-core
 │                 └── copyr-core
 ├── copyr-ipc ─── copyr-core
 ├── copyr-hotkeys ── copyr-config
 ├── copyr-screenshot ── copyr-core
 ├── copyr-clipboard ── copyr-core
 ├── copyr-store ── copyr-core
 ├── copyr-config
 └── copyr-core
```

- **`copyr-core`**：不可变条目模型（Text / Image / Video）、内容指纹与纯函数历史状态机（零 I/O、零 Wayland 依赖）。
- **`copyr-config`**：纯 TOML 配置模型（含 `[video]` 配置）、原子写盘与 CopyQ 既有配置导入器。
- **`copyr-store`**：SQLite（WAL）元数据索引（含无损在线列迁移）与内容寻址 PNG/视频首帧缩略图存储及 GC。
- **`copyr-clipboard`**：纯 Wayland 剪贴板监听接管、`text/uri-list` 文件 URI 载荷、防回环管线与 `virtual_keyboard` 自动粘贴。
- **`copyr-screenshot`**：纯 Wayland 帧捕获、全屏冻结选区浮层（截图/录屏双视觉模式）与 PNG 编码。
- **`copyr-video`**：纯 Wayland 持续帧流单次裁切、不抢焦点 `zwlr_layer_shell_v1` 录屏 HUD、CFR 节拍器与流式 H.264/MP4 编码器（`ffmpeg` / `gstreamer` / 零依赖纯 Rust `I_PCM` + `faststart` ISO BMFF 封装器）。
- **`copyr-hotkeys`**：规范化快捷键模型（18 应用内 + 13 全局）、冲突检测、动作分发与 Wayfire/Portal 全局同步。
- **`copyr-ipc`**：单实例 Unix Socket 服务与 `copyr` CLI 协议编解码（含 `record` / `record stop|cancel|status` / `-g`）。
- **`copyr-ui`**：轻量化纯 Wayland 主窗口（含视频卡片/录屏状态栏）、`F7` 视频预览/内联编辑、偏好设置界面与 SNI 动态红点托盘菜单。
- **`copyr-app`**：命令行入口、守护进程生命周期、录屏后台会话协调与模块装配。

## 4. 工程红线

1. **纯函数式核心**：状态转换与业务规则以不可变数据结构 + 模块级纯函数实现，避免 OOP 有状态对象封装。
2. **文件行数限制**：新增单文件严格 ≤ 400 行，超限时按功能边界拆分子模块。
3. **安全约束**：代码中严禁硬编码凭证、密钥或敏感路径内容；敏感剪贴板提示（如密码管理器 `secret` MIME）默认跳过记录。
4. **门禁验证**：每次交付必须通过 `scripts/check.sh`（格式、Clippy 零警告、单测、零 X11 审计、400 行检查）。
