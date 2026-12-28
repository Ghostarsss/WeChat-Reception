# WeChat-Reception

Windows 本机微信接收端（瘦身版），面向 Bot 接入：收实时消息、拉历史记录、发消息、下附件。

[下载](https://github.com/Ghostarsss/WeChat-Reception/releases/latest) · 安装版

> 本仓库是 [RulerCor/WeRC](https://github.com/RulerCor/WeRC) 的瘦身 fork，由 Ghostarsss 维护发布。下载请认准本仓库的 Releases，不要与上游或完整版混用。原项目采用 MITNC 1.0 非商业许可，署名与许可说明见文末。

## 瘦身说明

保留:

- 核心收发：实时消息、历史补读（recovered）、发文本/图片/文件/视频/语音/表情、附件下载。
- 表情编解码、语音编解码（语音条可下载/发送，转写交给后台）。
- 本机 HTTP API 与 MCP，附离线 API 文档。

砍掉（进行中）:

- ASR 语音转写：已从构建与打包中移除，不再下载语音模型与 Sherpa 运行时。
- 朋友圈、收藏、资料库/离线归档、桌面大 UI（只留极简配置页）：按阶段删除中，当前版本可能仍有残留入口。

![WeChat-Reception 连接首页](media/werc-welcome.png)

[使用说明](docs/usage.md) · [Bot 接入](docs/bot-client.md)

## 兼容性

- Windows 10 1903+ / Windows 11（x64）。
- 原生收发支持微信 x64 **4.2.1.57（推荐）、4.2.1.11、4.2.0.53、4.2.0.52、4.1.15.13、4.1.13.7** 的匹配构建。WeRC 检测核心文件并显示当前可用功能。
- 微信 4.2.2（2026-12-22 发布）尚未适配，请暂时使用推荐的 4.2.1.57，并关闭微信自动更新；适配进展见本仓库 Releases 说明。
- 请自行安装并登录微信，再按首次启动引导连接。
- 历史读取取决于本机保存的数据，无法保证完整。4.2.0.53 群引用的接收端跳转尚未确认。

## 源码

[从源码构建](docs/building.md) · [API 与 MCP](docs/bot-client.md)

源码公开。WeRC 原创部分采用 [MITNC 1.0](LICENSE)。helper 派生部分和其他第三方组件保留各自的许可证。

[WeRC 许可](LICENSE) · [第三方许可](licenses/THIRD-PARTY-NOTICES.md)
