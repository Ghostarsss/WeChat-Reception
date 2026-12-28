# WeChat-Reception

Windows 本机微信接收端（瘦身版），面向 Bot 接入：收实时消息、拉历史记录、发消息、下附件。
A lightweight Windows WeChat reception collector for bots: receive/send messages, history, attachments, HTTP API and MCP.

[下载 / Download](https://github.com/Ghostarsss/WeChat-Reception/releases/latest) · 安装版 / Installer

> 本仓库是 [RulerCor/WeRC](https://github.com/RulerCor/WeRC) 的瘦身 fork，由 Ghostarsss 维护发布。下载请认准本仓库的 Releases，不要与上游或完整版混用。原项目采用 MITNC 1.0 非商业许可，署名与许可说明见文末。
> This is Ghostarsss's slimmed fork of [RulerCor/WeRC](https://github.com/RulerCor/WeRC). Download from this repository's Releases only.

## 瘦身说明 / Slimming

保留 / Kept:

- 核心收发：实时消息、历史补读（recovered）、发文本/图片/文件/视频/语音/表情、附件下载。 / Core messaging, history backfill, sending, attachment download.
- 表情编解码、语音编解码（语音条可下载/发送，转写交给后台）。 / Emoticon codec and voice codec (transcription is left to the backend).
- 本机 HTTP API 与 MCP，附离线 API 文档。 / Local HTTP API and MCP, with offline API docs.

砍掉（进行中）/ Removed (in progress):

- ASR 语音转写：已从构建与打包中移除，不再下载语音模型与 Sherpa 运行时。 / ASR voice transcription: already removed from build and packaging.
- 朋友圈、收藏、资料库/离线归档、桌面大 UI（只留极简配置页）：按阶段删除中，当前版本可能仍有残留入口。 / Moments, Favorites, library/offline archive and the full desktop UI: being removed in stages; residual entry points may remain for now.

![WeChat-Reception 连接首页 / Connection screen](media/werc-welcome.png)

[使用说明 / User guide](docs/usage.md) · [Bot 接入 / Bot access](docs/bot-client.md)

## 兼容性 / Compatibility

- Windows 10 1903+ / Windows 11（x64）。
- 原生收发支持微信 x64 **4.2.1.11（推荐）、4.2.0.53、4.2.0.52、4.1.15.13、4.1.13.7** 的匹配构建。WeRC 检测核心文件并显示当前可用功能。 / Native messaging supports matching WeChat x64 builds of **4.2.1.11 (recommended), 4.2.0.53, 4.2.0.52, 4.1.15.13, and 4.1.13.7**. WeRC checks the core binary and shows available features.
- 微信 4.2.2（2026-12-22 发布）尚未适配，请暂时使用推荐的 4.2.1.11，并关闭微信自动更新；适配进展见本仓库 Releases 说明。
- 请自行安装并登录微信，再按首次启动引导连接。 / Install WeChat separately, sign in, and follow the first-run setup.
- 历史读取取决于本机保存的数据，无法保证完整。4.2.0.53 群引用的接收端跳转尚未确认。 / History depends on locally available data and may be incomplete. Recipient-side group quote navigation on 4.2.0.53 remains unverified.

## 源码 / Source

[从源码构建 / Build from source](docs/building.md) · [API 与 MCP / API and MCP](docs/bot-client.md)

源码公开。WeRC 原创部分采用 [MITNC 1.0](LICENSE)。helper 派生部分和其他第三方组件保留各自的许可证。 / Original WeRC code is source-available under [MITNC 1.0](LICENSE). Helper-derived code and other third-party components retain their own licenses.

[WeRC 许可 / WeRC license](LICENSE) · [第三方许可 / Third-party notices](licenses/THIRD-PARTY-NOTICES.md)
