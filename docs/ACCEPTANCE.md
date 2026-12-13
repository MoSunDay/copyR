# copyR 纯 Wayland 端到端验收报告 (`docs/ACCEPTANCE.md`)

## 1. 验收环境
- **操作系统**：Ubuntu 24.04.5 LTS（Linux x86_64）
- **会话与合成器**：纯 Wayland（`SESSION=wayland`，`DESKTOP=m0-wayfire`，Wayfire 0.11 / wlroots 0.20）
- **显示器**：`eDP-1` (`LG Display 0x07AC 0x070101A1`)，物理 `2880×1920@120Hz` / 逻辑 `1920×1280 @ 1.50×` 分数缩放
- **托盘宿主**：`m0-panel`（`org.kde.StatusNotifierWatcher`）
- **工具链**：Rust `1.100.1`
- **验收脚本**：[`scripts/e2e_verify.sh`](../scripts/e2e_verify.sh)（隔离临时 `XDG_RUNTIME_DIR`/`XDG_CONFIG_HOME`/`XDG_DATA_HOME`，不污染日常数据）

## 2. 零 X11 依赖审计（PASS）
- **Cargo 依赖树检查**（`cargo tree --workspace --edges normal,dev`）：零 `x11rb` / `x11-dl` / `libx11` / `xcb` / `arboard`。
- **动态链接库检查**（`ldd target/debug/copyr`）：仅依赖以下系统基础库，**零 `libX11` / `libxcb` / `libGL` / `libQt` / `libGTK`**：
  - `libxkbcommon.so.0`
  - `libgcc_s.so.1`
  - `libm.so.6`
  - `libc.so.6`

## 3. 实机纯 Wayland 端到端验收矩阵

| 编号 | 验收项 | 覆盖协议 / 机制 | 实测结果 | 状态 |
|---|---|---|---|---|
| E2E-01 | 零 X11 静态与动态审计 | `cargo tree` + `ldd` | 零 X11/XWayland 依赖 | **PASS** |
| E2E-02 | 单实例锁与 Unix IPC 权限 | `flock` + `0600 copyr.sock` + NDJSON | 权限 `600`，`copyr ping` → `pong` | **PASS** |
| E2E-03 | Wayland 剪贴板协议协商 | `ext_data_control_v1` / `zwlr_data_control_v1` | 优先协商 `ExtV1`（`0.17s` 3/3 通过） | **PASS** |
| E2E-04 | 文本记录、中文 UTF-8、去重置顶与暂停/恢复 | `wl-copy` + `copyr list/read/disable/enable` | 中文正常捕获；重复复制置顶不增条；暂停期间零污染 | **PASS** |
| E2E-05 | 外部截图工具捕获（`grim \| wl-copy`） | `image/png` 优先链路 + 落盘去重 | 捕获 `240×180`（1.5× HiDPI，10,508 B）且严格记 1 条 | **PASS** |
| E2E-06 | 内置全屏截图与防回声（`copyr screenshot --full`） | `ext_image_copy_capture_v1` + 1500ms 自抑制 | `2880×1920` 捕获 `108ms`，PNG `1,931,454 B` 与 `wl-paste` 逐字节一致，零重复入库 | **PASS** |
| E2E-07 | HiDPI 选区裁切与坐标映射精度 | `zwlr_layer_shell_v1` + `wp_viewporter` | 1.5× 逻辑→物理坐标双向映射、反拖、微拖动取消与重入锁全通过 | **PASS** |
| E2E-08 | 活跃窗口感知与虚拟键盘回贴 | `zwlr_foreign_toplevel_manager_v1` + `zwp_virtual_keyboard_v1` | 准确识别 `terminator-rust`（自动选 `Ctrl+Shift+V`），XKB v1 keymap 上传通过 | **PASS** |
| E2E-09 | CLI 条目切换与重启持久化 | `select`/`next`/`previous`/`reload`/`exit` + SQLite WAL | 文本与 PNG 均可回写剪贴板；重启后历史与截图 Blob 100% 完整一致 | **PASS** |
| E2E-10 | 原生 Wayland UI、IME 与 SNI 托盘 | `xdg_wm_base` + `wp_fractional_scale_v1` + `zwp_text_input_v3` + `zbus` SNI | 全部 Wayland 协议绑定通过；`m0-panel` SNI 注册/状态刷新/退出 `0.01s` 通过 | **PASS** |
| E2E-11 | 快捷键解析、Wayfire 热同步与 Headless 回归 | `scripts/check.sh`（无图形/无 DBus） | 73 项 headless 单元与回归测试全绿，零 clippy 警告，全仓库 `.rs` `<= 400` 行 | **PASS** |

## 4. 复现方式
```bash
# Headless 全量门禁（无需 Wayland/X11/DBus）
./scripts/check.sh

# 纯 Wayland 实机隔离端到端验收
./scripts/e2e_verify.sh
```
