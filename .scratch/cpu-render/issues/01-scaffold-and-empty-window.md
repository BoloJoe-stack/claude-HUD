# 01: 骨架与空窗口

**What to build:** 独立副本可编译运行：移除 eframe/egui/wgpu/glow/winit 等 GPU 与窗口库依赖，建立内部几何类型模块；创建纯 Win32 分层窗口（白底圆角空面板，显示在配置位置并置顶按配置）；启动后台轮询线程并把唤醒改为窗口消息；退出时正常停止并合并轮询线程。

**Blocked by:** None (can start immediately)

**Status:** done (accepted 2026-12-23, commit 59669c5)

- [x] 新目录工程可 `cargo build --release`，非 UI 模块既有测试全部通过
- [x] 程序启动显示空白圆角面板窗口，位置来自配置并夹回可见桌面
- [x] 后台轮询运行，`diagnostics.log` 出现 `poll` 行；数据更新能触发窗口重绘
- [x] 常驻工作集进入 20 MB 量级（记录实测值：工作集、私有提交、模块清单）
- [x] 退出时轮询线程被 join，无残留线程
