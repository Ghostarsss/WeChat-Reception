# 新微信档案回归检查清单

新增精确档案（profile）时，除连接外必须连带验证，缺一不可发布：

1. 入口映射：98 入口逐项唯一命中或投票定位；短 getter/模板函数核调用点数与旧版量级一致；函数重构项（签名未命中）单独标注对应功能。
2. 全仓 Profile 判断审计：所有 `core_profile_id==旧编号` 白名单/偏移条件逐个决定是否加新编号；settings 等有意不加的写明原因。
3. 结构偏移假设：AddMsg 布局（type/content/voice buffer/server_id/batch stride）、语音对象 copied/duration 偏移、下载 dispatcher getter，逐项与旧版字节/调用点对比。
4. 媒体真机冒烟：文字、图片、语音（接收播放+回填+发送）、视频、文件、表情、引用、群提及各一条；语音重点看 VOICE_* 报错码，media db voice_data 头格式（0x02#!SILK_V3 或 #!SILK_V3）确认。
5. 历史补读、附件下载、朋友圈读/发/赞/评各验一次。
6. 发布说明与 UI 支持范围同步新版本号。
