<div align="center">

<img src="assets/logo.png" width="136" height="136" alt="copyR logo" />

# copyR

**纯 Rust、纯 Wayland（零 X11）的极简 [CopyQ](https://github.com/hluk/CopyQ) 替代品**

*专注剪贴板图文/视频历史、CopyQ 一致快捷键与配置、原生 HiDPI 截图，以及原生区域/全屏截视频生成 MP4 并自动入库。*

[![Rust](https://img.shields.io/badge/Rust-Pure%20Functional-orange?logo=rust)](https://www.rust-lang.org/)
[![Wayland](https://img.shields.io/badge/Wayland-Native%20%7C%20Zero%20X11-4C9AFF)](docs/ACCEPTANCE.md)
[![Binary](https://img.shields.io/badge/Release%20Binary-4.75%20MiB-48CC88)](docs/BENCHMARK.md)
[![Idle RSS](https://img.shields.io/badge/Idle%20RSS-6.93%20MiB-48CC88)](docs/BENCHMARK.md)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](#license)

</div>

---

## 项目简介

`copyR` 参考 [CopyQ](https://github.com/hluk/CopyQ) 的日常核心交互，用纯 Rust + 原生 Wayland 协议栈从零实现，聚焦并打磨最高频的五项能力：

1. **剪贴板图文与视频历史**：后台常驻监听文本与图片/截图（含 `grim`/`wl-copy`/浏览器/微信等来源），SHA-256 去重置顶、Pin 防淘汰、SQLite WAL + 内容寻址 PNG/缩略图存储、源进程退出后保持剪贴板；录屏完成后自动将 MP4 写入 `text/uri-list` / `x-special/gnome-copied-files`（可直接粘贴文件至聊天软件或文件管理器）并附首帧缩略图入库（零回声双记）。
2. **原生 HiDPI 截图并自动入库**：仿 CopyQ `ScreenshotRectWidget` 的交互式全屏选区（十字准星、暗化背景+高亮选区、黑白双描边、实时 `W×H` 尺寸徽标），支持 `1.5×`/`2×` 分数缩放物理像素精准裁切，截完静默同步写入剪贴板与历史顶部（零回声双记）。
3. **原生 HiDPI 区域/全屏截视频（MP4）**：与截图一致的交互式冻结选区拖拽框选（红色双描边 + 红点 `REC W×H` 偶数对齐尺寸徽标），同时支持 `-g "X,Y WxH"` 指定区域与 `--full` 全屏录制；基于 `ext_image_copy_capture_v1` / `zwlr_screencopy_v1` 单次裁切零拷贝流式抓帧，配不抢焦点的 `zwlr_layer_shell_v1` 悬浮 HUD（红点计时 + `■ 停录` / `× 取消`）；流式编码为 `faststart` H.264/AVC MP4（自动检测 `ffmpeg libx264` → `gst-launch-1.0 x264enc + mp4mux` → 零依赖纯 Rust 内置 H.264 Baseline 兜底）。
4. **CopyQ 一致快捷键与可视化配置**：完整兼容 CopyQ 应用内 18 项与全局 13 项快捷键（含 `Ctrl+Alt+R` 区域录屏/停录切换），支持 `Ctrl+P` 三标签偏好设置（含 `[video]` 帧率/画质/编码器/保存目录）、实时按键录制、同作用域冲突检测、一键导入 `~/.config/copyq/` 以及 Wayfire `wayfire.ini` 托管区块热同步。
5. **轻量极速 UI 与托盘**：`Alt+S` 无边框极速历史弹窗（`1..9` 一键回贴，含「录屏/停录」按钮）、主窗口打字即搜与中文 IME（`zwp_text_input_v3`）、`F2` 内联编辑、`F7` 自适应大图/视频首帧/全文预览（支持 `1:1` 像素查看、另存 PNG、复制 MP4 文件与调用系统播放器打开）、`F4`/`Ctrl+Shift+C` 元数据弹窗、原生 SNI/DBusMenu 系统托盘（录屏态自动切换红点图标与「停止/取消录屏」菜单，兼容 `m0-panel`）。

> **零 X11，但完整兼容 XWayland 应用（含 Linux 微信）**：`copyR` 本身不链接任何 `libX11`/`libxcb`/`Qt`/`GTK`，通过 `O_NONBLOCK` `POLLOUT` 异步流式管道与完整 XWayland/Qt MIME 协商（`UTF8_STRING`/`STRING`/`TEXT`/`image/png`/`image/bmp`/`image/jpeg`），与 wlroots XWayland 剪贴板桥接无缝互通。

---

## 实测性能对比（Wayfire 0.11 / `2880×1920 @ 1.5×`）

| 指标 | 原版 Qt5 CopyQ（同机实测） | **copyR Release** | 提升 |
|---|---:|---:|---|
| 后台静默内存（RSS） | ~277 MiB（4 进程合计） | **6.93 MiB** | 降低 **~40×** |
| 静默后台 CPU（3s 采样） | 0.1% – 0.2% | **0.000%** | 纯事件驱动零空转 |
| 冷启动至 IPC 就绪 | ~400–800 ms | **18.1 ms** | 快 **>20×** |
| `Alt+S` 快捷菜单响应 | ~60–120 ms | **15.88 ms** | 3× 优于 50ms 目标 |
| CLI IPC 往返延迟 | ~40–80 ms | **1.32 ms** avg | 快 **>30×** |
| 3K 全屏截图端到端 | ~300–500 ms | **146.0 ms** avg | 抓帧 + PNG + 入库 |
| 产物与动态依赖 | 3.3 MB + ~120 MB Qt5/X11 | **4.75 MiB** 单文件 | 仅 `libc/libm/libgcc_s/libxkbcommon` |

详见 [docs/BENCHMARK.md](docs/BENCHMARK.md) 与 [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md)。

---

## 功能边界（保留 vs 刻意精简）

| 维度 | 完整保留 / 兼容 CopyQ | 刻意精简（不做） |
|---|---|---|
| **剪贴板历史** | 文本 + PNG 截图/图片 + MP4 录屏（含首帧缩略图与 `text/uri-list` 文件剪贴板）、去重置顶、Pin 保护、`max_items`、暂停/恢复、源退出接管、密码管理器敏感标记跳过 | 多标签页树、HTML 富文本编辑器、`itemsync` 目录同步、GPG 加密 |
| **原生截图与截视频** | 交互式区域/全屏截图、交互式区域（`-g` 固定区域 / 全屏）录屏生成 `faststart` H.264 MP4、1.5×/2× HiDPI 物理像素精准裁切、不抢焦点悬浮 HUD、自动写入剪贴板与历史 | 涂鸦/马赛克/贴纸标注、视频非线性剪辑、多音轨混音 |
| **快捷键与配置** | 18 项应用内 + 13 项全局快捷键（含 `Ctrl+Alt+R` 录屏）、`Ctrl+P` 设置（含 `[video]` 参数）、录制弹窗、冲突检测、CopyQ 一键导入、Wayfire 热同步 | QtScript/JS 脚本引擎、`F6` 自定义命令、FakeVim、进程管理器、CSS 主题 |
| **交互与托盘** | 主窗口增量搜索、中文 IME、`F2`/`Ctrl+N` 内联编辑、`F7` 预览、`F4`/`Ctrl+Shift+C` 详情、`Alt+S` 弹窗、SNI 托盘 | X11 / XWayland 客户端运行时 |

---

## CopyQ 快捷键对照表

### 全局快捷键（Wayfire 托管块 / 合成器触发）

| 动作 | 默认快捷键 | CLI 命令 | 说明 |
|---|---|---|---|
| 快捷历史弹窗 | `Alt+S` | `copyr menu --autostart` | 无边框悬浮菜单，`1..9` 瞬时回贴 |
| 显示/隐藏主窗口 | `Super+V` | `copyr toggle --autostart` | 切换 CopyQ 风格主历史窗口 |
| 交互式区域截图 | `Ctrl+Alt+A` / `Shift+Print` | `copyr screenshot --autostart` | 选区截图 → 自动同步剪贴板与历史顶部 |
| 全屏截图 | （可配置） | `copyr screenshot --full` | 全屏捕获 → 自动同步剪贴板与历史顶部 |
| 交互式区域录屏 / 停录 | `Ctrl+Alt+R` | `copyr record --autostart` | 首次按下框选区域开始录 MP4；录制中再按一次立即停止并入库 |
| 全屏录屏 / 停录 | （可配置） | `copyr record --full --autostart` | 一键开始/停止全屏 MP4 录制 |
| 鼠标处显示窗口 | （可配置） | `copyr show-at-cursor` | 呼出主窗口 |
| 复制/粘贴下一条·上一条 | （可配置） | `copyr next` / `previous` / `paste-next` / `paste-previous` | 顺序步进历史 |
| 粘贴纯文本 | （可配置） | `copyr paste-plain` | 剥离格式以纯文本回贴 |
| 暂停/恢复记录 | （可配置） | `copyr toggle-storing` | 暂停或恢复监控并刷新托盘图标 |

### 主窗口与应用内快捷键

| 动作 | 默认快捷键 | 说明 |
|---|---|---|
| 激活并回贴 | `Enter` / 双击 | 写回剪贴板、隐藏窗口并自动回贴（终端自动 `Ctrl+Shift+V`，普通窗口 `Ctrl+V`） |
| 快速激活前 9 条 | `1` – `9` | 列表态一键激活对应条目 |
| 即时增量搜索 | 直接打字 / `Ctrl+F` | 支持中文 IME、英文、分辨率（如 `2880x1920`）、`截图` |
| 逐层退出 / 隐藏 | `Esc` | 弹窗 → 菜单 → 内联编辑 → 清空过滤 → 隐藏窗口 |
| 复制 / 粘贴 / 删除 | `Ctrl+C` / `Ctrl+V` / `Del` | 支持 `Ctrl`/`Shift` 多选，Pin 条目默认受保护 |
| 新建 / 原地编辑 | `Ctrl+N` / `F2` | 多行编辑，`F2` 或 `Ctrl+Enter` 保存落盘 |
| 切换大图/全文预览 | `F7` | 宽屏右侧分栏、窄窗底部折叠；图片支持适应窗口 / `1:1` 像素切换与另存 PNG |
| 条目详情 / 当前剪贴板 | `F4` / `Ctrl+Shift+C` | 查看 MIME、SHA-256 短摘要、尺寸/体积、时间与来源 |
| 置顶与排序 | `Alt+P` / `Ctrl+Up·Down·Home·End` | 置顶保护、上移、下移、置顶、置底 |
| 暂停/恢复记录 | `Ctrl+Shift+X` | 同步切换托盘状态图标 |
| 上下文菜单 / 偏好设置 / 退出 | 右键·`Shift+F10` / `Ctrl+P` / `Ctrl+Q` | 精简 6 项高频动作菜单与三标签设置窗 |

### 截图与录屏选区操作
- **左键拖拽**：任意方向框选区域，松手即完成截图，或以红框 `REC W×H`（偶数对齐）进入持续录屏并弹出悬浮 HUD
- **停止/取消录屏**：点击悬浮 HUD 的 `■ 停录` / `× 取消`，或再次触发 `Ctrl+Alt+R`，或在托盘菜单/主窗口/CLI 执行 `copyr record stop` / `copyr record cancel`
- **右键 / `Esc` / 任意键 / 微小点击（`< 4px`）**：选区阶段安全取消

---

## 纯 Wayland 协议栈

| 功能域 | 使用的原生 Wayland / D-Bus 协议 |
|---|---|
| 剪贴板监听与接管 | `ext_data_control_v1`（优先） / `zwlr_data_control_v1`（回退） |
| 屏幕画面捕获与连续录屏 | `ext_image_copy_capture_v1`（优先） / `zwlr_screencopy_v1`（回退） + `zxdg_output_v1`（复用 `wl_shm` 与单次裁切） |
| 选区浮层、录屏 HUD 与 `Alt+S` 弹窗 | `zwlr_layer_shell_v1` + `wp_viewporter` + `wp_cursor_shape_v1`（HUD 采用 `KeyboardInteractivity::None` 不抢焦点） |
| 主窗口与偏好设置 UI | `xdg_wm_base` + `zxdg_decoration_manager_v1` + `wp_fractional_scale_v1` + `wp_viewporter` + `zwp_text_input_v3`（中文 IME） + `tiny-skia` / `fontdb` / `ab_glyph` |
| 自动回贴目标感知与注入 | `zwlr_foreign_toplevel_manager_v1` + `zwp_virtual_keyboard_v1`（最小 XKB v1 keymap） |
| 系统托盘 | D-Bus `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu`（`zbus`，兼容 `m0-panel`） |

---

## 安装与从 CopyQ 平滑迁移

### 1. 构建并安装到 `~/.local`
```bash
git clone git@github.com:MoSunDay/copyR.git
cd copyR
./scripts/install.sh            # 安装 ~/.local/bin/copyr、.desktop 启动器与 SVG/PNG 图标
# ./scripts/install.sh --systemd  # 可选：同时安装 systemd --user 模板
```

### 2. 从 CopyQ 一键平滑迁移（支持演练与一键回退）
```bash
# 仅演练：预览导入配置、Wayfire 托管区块与冲突项（不改动任何文件）
./scripts/migrate-from-copyq.sh --dry-run

# 正式切换：导入 ~/.config/copyq/ -> ~/.config/copyr/config.toml，
# 自动备份 ~/.config/wayfire.ini 并切换快捷键与自启动至 copyR
./scripts/migrate-from-copyq.sh --apply

# 随时一键无损回退至原版 CopyQ：
./scripts/migrate-from-copyq.sh --rollback
```

### 3. 常用 CLI 命令
```bash
copyr                        # 启动单实例后台守护进程（已运行则唤起主窗口）
copyr toggle                 # 显示/隐藏主窗口
copyr menu                   # 呼出 Alt+S 快捷历史弹窗
copyr screenshot [--full]    # 交互式区域（或全屏）截图并写入剪贴板与历史
copyr record                 # 交互式框选区域录屏（录制中再执行即停录并保存 MP4）
copyr record -g "120,80 640x400" --fps 30 -o ~/Videos/demo.mp4  # 指定逻辑区域录屏
copyr record --full          # 全屏录屏（支持 --fps / --max-secs / -o / --no-cursor）
copyr record stop | cancel | status  # 停止并入库 / 取消丢弃 / 查询录屏状态
copyr list [--limit 20]      # 列出最近历史条目
copyr read [INDEX]           # 读取文本正文或图片元数据
copyr select [INDEX]         # 将历史条目写回系统剪贴板
copyr disable | enable       # 暂停 / 恢复剪贴板监控
copyr reload                 # 热重载 ~/.config/copyr/config.toml
copyr import-copyq --dry-run # 预览内置 CopyQ 配置导入结果
copyr exit                   # 优雅退出后台守护进程
```

---

## 工程结构与校验脚本

Workspace 由 10 个纯函数式 Rust crate 组成（详见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)），严格执行全仓库单文件 `<= 400` 行与零 X11 依赖门禁：

```bash
./scripts/check.sh       # Headless 全量门禁：<=400行、零X11、fmt、clippy -D warnings、90 项无头单测
./scripts/e2e_verify.sh  # 纯 Wayland 实机隔离端到端验收（含文本/截图/区域录屏 MP4/重连/重启持久化）
./scripts/bench.sh       # Release 体积、冷启动、静默 CPU/RSS、FD/SHM 泄漏与千次压测
```

---

## License

MIT
