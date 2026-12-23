# copyR 性能基准与常驻稳定性报告 (`docs/BENCHMARK.md`)

## 1. 测试环境与方法
- **硬件与桌面**：Ubuntu 24.04.5 LTS（x86_64），纯 Wayland（Wayfire 0.11 / wlroots 0.20），`eDP-1` `2880×1920@120Hz @ 1.50×` HiDPI，`m0-panel` SNI 托盘。
- **构建产物**：`cargo build --release -p copyr-app`（`opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `strip = "symbols"`），单二进制体积 **4.75 MiB**（`4868 KiB`，已内置 `copyr-video` 截视频模块），动态依赖仅 `libxkbcommon`、`libgcc_s`、`libm`、`libc`（零 `libX11` / `libxcb` / Qt5 / GTK）。
- **复现脚本**：[`scripts/bench.sh`](../scripts/bench.sh) 与 [`soak_tests.rs`](../crates/copyr-app/src/soak_tests.rs)（完全隔离临时目录，不污染用户配置与历史）。

## 2. 本轮性能优化项（06-3）
1. **主窗口缩略图增量缓存（`sync_thumb_map`）**：仅按需解码新增图片哈希并自动清理已淘汰哈希，消除稳态重绘时的重复磁盘读取与 PNG 解码。
2. **`F7` 原图预览单条有界缓存**：折叠预览或切换条目时立即释放上一张 3K 解码 RGBA 缓冲，主窗口关闭时全部释放，峰值内存可控。
3. **`Alt+S` 快捷弹窗限额缩略图加载（`load_thumb_map_limited`）**：仅解码顶部 `tray_items` 条目（默认 8 条），在历史包含 60 张高清截图时仍保持 15ms 级渲染弹出。

## 3. 实测基准数据与 Qt5 CopyQ 对比

### 3.1 常驻守护进程实机指标（Live Wayfire 0.11）

| 指标 | 原版 Qt5 CopyQ（同机实测） | **copyR Release（纯 Wayland）** | 验收目标 | 结论 |
|---|---|---|---|---|
| 后台常驻内存（RSS） | ~277 MiB（4 进程合计：`134.6 + 76.2 + 44.5 + 29.0` MiB） | **6.93 MiB**（静默）/ **19.24 MiB**（3 次 3K 截屏后） | 低常驻内存 | **PASS（降低 ~40×）** |
| 静默后台 CPU（3 秒采样） | 0.1% – 0.2%（含后台脚本子进程抖动） | **0.000%**（纯事件驱动 `poll()`/`accept()`） | `< 0.2%` | **PASS** |
| 冷启动至 IPC 就绪 | ~400–800 ms | **18.1 ms** | `< 150 ms` | **PASS** |
| CLI IPC 往返延迟（50 次） | ~40–80 ms | **1.32 ms** avg / **3.13 ms** p95 | `< 5 ms` | **PASS** |
| 3K（`2880×1920`）全屏截图端到端 | ~300–500 ms | **146.0 ms** avg（抓帧 + PNG + SQLite + 剪贴板） | 流畅无卡顿 | **PASS** |
| 区域/全屏 MP4 截视频实测（`e2e_verify.sh`） | — | `960×600`（`1.4s / 29f / 217 KiB`）与 3K `2880×1920`（`1.45s / 29f / 465 KiB`）`avdec_h264` 零错解码 | 流畅稳定播放 | **PASS** |
| 进程 FD 与 SHM 泄漏检测 | — | FD **`12 → 12`**，`memfd:copyr` **`0 → 0`** | 无持续爬升 | **PASS** |

### 3.2 高强度压测指标（200 条混合历史含 60 张 2K PNG）

| 压测场景 | 实测耗时 / 数值 | 验收判定 |
|---|---|---|
| 200 条混合历史（60 张 1920×1080 PNG）SQLite WAL 重载 | **0.32 ms** | **PASS** |
| 连续 1,000 次剪贴板复制入库与周期落盘 | **202 ms**（0.20 ms/次） | **PASS** |
| 连续 50 次 `1280×720` 截图编码 + Blob/缩略图落盘 + GC | **1,313 ms**（26.3 ms/次） | **PASS** |
| 100 次主窗口 + `Alt+S` 弹窗 `1.5×` HiDPI 呼出渲染循环 | **2,426 ms** 总计，`Alt+S` 均值 **15.88 ms**（`< 50 ms`） | **PASS** |
| 压测后孤儿 Blob / 缩略图清理核验 | 50 引用 == **50 blobs == 50 thumbs**（零孤儿） | **PASS** |
| 压测前后进程 FD 数量 | **`7 → 7`**（零泄漏） | **PASS** |

## 4. 一键复现
```bash
./scripts/bench.sh
```
