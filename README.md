# 场景工作台

基于 Tauri 2、React 19、TypeScript、Rust 和 SQLite 的 Windows 桌面 Agent 工作台。模型运行时由固定版本的官方 `@deepseek-ai` npm 核心包和工作台的 Cordis 桥接插件组成。

## 开发与构建

开发环境需要 Windows x64、Node.js 26.13.1、pnpm 11、Rust MSVC 工具链、Visual Studio C++ Build Tools 和 WebView2。打包 Windows Computer Use 辅助程序还需要 Git 和 .NET 10 SDK。

```powershell
pnpm install --frozen-lockfile
pnpm --dir runtime install --frozen-lockfile --strict-peer-dependencies
pnpm --dir runtime/extensions install --frozen-lockfile --strict-peer-dependencies
pnpm tauri dev
```

`pnpm test:runtime` 验证 Harness 会话恢复、场景隔离和 DeepSeek 流式转发。运行 `cargo test --manifest-path src-tauri/Cargo.toml` 验证 MCP 审批归属、模板导入和技能发布事务。

`pnpm tauri build --bundles nsis` 生成 Windows 安装器，并随包携带锁定的 Node.js、Harness 核心和资源校验清单。开发模式从本机 Node.js 启动运行时。

## 使用

场景栏切换项目开发、资料整理和个人复盘。每个场景有自己的身份卡、常驻会话、草稿、目录授权和布局。「预览分屏」把会话放到右侧。项目开发的默认预览重现淋雨家个人站的联系方式，配置自己的 HTTPS 或本机开发地址后使用内嵌 WebView。

在设置里使用自己的 DeepSeek API Key 并测试连接。工作台在发送前显示会话、身份卡、交接和材料范围。模型建议的工作区修改进入「待确认」，批准后按基线检查并应用。文件资源管理器单击文件打开独立编辑器，支持 Ctrl+S。

麦克风位于「受控访问」右侧，使用 Windows 已安装的中文离线识别器。结束录音后把识别结果填入当前会话草稿，由用户发送。

在「插件 → 发现」添加 DSH 插件索引，选择版本并确认安装，也可在「已安装」直接检查 npm 或 Git 来源。已启用组合包的工具在独立的 Windows AppContainer 内运行。原生桌面操作使用 DSH Windows 提供方。在常驻会话说明目标应用、窗口及操作，Agent 发起申请后从任务的待确认入口批准本次调用。

## 本地数据

- 应用数据位于 `<安装目录>\data\`，首次启动创建。升级后首次启动会从旧版应用数据目录复制已有数据，并保留原目录作为备份。其中 `workbench.sqlite3` 保存场景和可见记录，`dsh\sessions\` 保存 Harness 会话日志。设置保存时创建明文 `credentials.json`，由 Rust 宿主读取 DeepSeek Key 和 HTTP MCP 访问令牌。加密备份和 Agent 项目文件授权排除该文件。原来使用系统凭据的用户需要在设置中重新录入。
- 技能索引识别 `~/.agents/skills`、`~/.dsh/skills` 和应用目录中的已有技能。受管理的发布版本存放在 `skills\shared\<id>\<revision>\SKILL.md` 或 `scenes\<scene-id>\skills\<id>\<revision>\SKILL.md`，由 SQLite 的版本指针决定当前版本。
- 在会话里可以直接交代全局约定，例如「以后所有场景都用中文回答」。也可发送「安装这个技能」并附上 `SKILL.md`，或指定已选的工作区文件、公开 GitHub 技能地址。AI 安装后会登记到技能索引。技能默认共享，指定场景时按该场景安装。
- 官方模型出站由 Rust 宿主发起。MCP 配置存放在 `mcp\servers\`，支持远程 HTTPS、本机 HTTP 和用户选择的标准输入输出服务程序。Agent 调用必须先在本次任务里勾选连接器，再审阅并批准具体请求。手动调用入口位于「安全与插件」。
- 本地备份使用带内容摘要的 AES-256 ZIP。恢复创建新场景和新常驻会话，旧历史可从归档查看。此前导出的 `workbench-snapshot-*.zip` 可用「预览备份」打开。

## 自进化与模板导入

为场景选择一条启用的记忆后，任务验收时会从用户请求或验收证据中提取带有「以后」「长期约定」等明确标记的规则并生成候选。候选在自进化页面运行本地策略回放，可追加 DeepSeek 对比回放。技能发布必须同时通过两类回放和人工批准，之后可在发布记录中回滚。

在「技能索引」选择「导入技能扩展包」，确认预览后把包内技能导入当前场景的候选列表。JSON 中的每个 `skills` 条目都是一份完整的 `SKILL.md`。候选沿用技能回放和发布流程。

```json
{
  "version": 1,
  "name": "资料整理",
  "skills": ["---\nname: citation-check\ndescription: 核对引用和来源\nallowed-tools: [read_file]\n---\n逐条检查引用并保留来源。"]
}
```

在命令台会话描述希望创建的场景。AI 根据用途选择模板、生成身份卡并创建场景。新场景自动绑定独立的常驻会话，并显示在顶栏和命令台关系图。工作目录可在新场景的会话中选择。

命令台的「会话操作」菜单提供「导入场景模板」。选择模板所在目录，预览场景、定位卡、交接、记忆和引用后再确认。导入会分配独立会话，并将原会话和资产保留为本地引用。目录授权由用户重新选择。

## 签名发布

正式构建启动后会检查更新，运行期间每 6 小时复查一次。发现新版本时在工作台提示，也可在「设置 → 应用更新」手动检查。确认后显示下载进度并校验安装包签名。若有任务或录音在进行，工作台会保留已下载的更新，待结束后可点击「安装并重启」。

GitHub Actions 在推送与 `src-tauri/tauri.conf.json` 版本一致的 `vX.Y.Z` 标签时，构建并签名 Windows NSIS 安装包，再把安装包、签名和 `latest.json` 发布到 GitHub Releases。首次启用时，在仓库 Variables 中配置 `WORKBENCH_UPDATE_PUBKEY`，在 Secrets 中配置 `TAURI_SIGNING_PRIVATE_KEY`。私钥有密码时设置 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`，后续版本沿用同一签名密钥。

本地执行 `pnpm release:signed` 也可生成签名安装包。更新默认读取本项目 GitHub Releases 的 `latest.json`，可通过 `WORKBENCH_UPDATE_ENDPOINT` 指定其他 HTTPS 更新源。Authenticode 使用 Windows 代码签名证书配置。

## 发布验收

Windows 使用 Job Object 管理运行时进程生命周期。操作系统级目录和出站隔离、干净系统安装、正式更新通道及真实麦克风需要独立验收。
