# Agent Dock

基于 Tauri 2、Rust、React 和 TypeScript 的本地 AI 工具配置管理桌面应用。功能范围见[需求规格说明书](doc/需求开发.md#9-验收与需求追踪)，实现和验证状态见[逐项交付记录](doc/验收记录.md)。

开发环境需要 Node.js、Rust 和对应平台的 Tauri 原生依赖。安装依赖后，运行 `npm run tauri dev` 启动桌面开发环境。运行 `npm run tauri build -- --no-bundle` 构建 release 可执行文件，再按下文生成便携目录。

Provider 详情页可检查内置预设更新，预览确认后只更新仍跟随模板的字段，保留用户修改过的配置。历史连接和导入的新连接没有来源记录时不会自动关联预设。DeepSeek 模板版本 1 根据 2026-10-28 官方目录提供 `deepseek-flash` 和 `deepseek-v4-pro`，其他模板仍为版本 0；实现与验证范围见[逐项交付记录](doc/验收记录.md)。公开模型目录不代表上游连接或路由兼容性通过核验。

## 便携发布目录

构建 Tauri release 后，Windows 可运行 `npm run package:portable:windows` 生成 `dist-portable/`；macOS/Linux 可运行 `npm run package:portable:unix`，也可直接执行脚本。目录中的程序和 `config/` 必须一起移动；业务数据库与应用配置固定在程序目录旁，不会把凭据写入发布清单。Windows 将 WebView 缓存固定到 `config/webview`；当前 Windows 正式 release 便携目录为 [dist-portable-windows-0.1.0-20261114-I399r2](dist-portable-windows-0.1.0-20261114-I399r2/)，可运行其中的 Agent Dock.exe（未签名，需 WebView2），包含I395至I399项目原生发布与路径身份修复；发布目录config为空且从未启动。真实桌面项目联合验收使用独立同哈希程序，范围及未验证项见[交付记录](doc/验收记录.md)。该目录替代I394发布包，历史产物保留。I358 已实现 Linux 固定缓存和原生启动错误提示，尚缺 Linux 编译及运行验证；macOS 固定缓存方案和完整便携验收仍未完成，详见[实现方案 D01](doc/实现方案.md#202-待明确事项)及逐项交付记录。Unix 脚本的第一个参数为输出目录，第二个参数可指定 release 可执行文件路径。

打包脚本使用项目构建环境中的 Node.js，只接受全新输出目录，已有空目录、发布目录或运行配置目录均拒绝，防止把历史数据库和凭据文件夹带进发布包。需要再次打包时请选择新目录，例如 `node scripts/prepare-portable.mjs dist-portable-0.1.0`。发布成功后，目录含程序、空 `config/`、说明和 SHA-256 清单；含 `.incomplete` 的目录表示打包失败，请勿发布。脚本不会升级或覆盖已有安装。

Windows 运行需要 WebView2 Runtime；Linux 需要 WebKitGTK 4.1；macOS 签名、许可和三平台完整运行依赖仍须按发布验收确认。云盘仅传递所有设备均已关闭应用的便携目录，异机凭据和路径需要重新关联。
