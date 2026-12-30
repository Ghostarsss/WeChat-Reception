use crate::Application;
fn received_file_descriptor(
    payload: &werc_domain::receive::ReceivedTextPayload,
) -> werc_domain::AppResult<werc_domain::received_media::ReceivedFileDescriptor> {
    let mut message = payload.message.clone();
    message.metadata = werc_domain::message_card::received_xml(payload).map(str::to_owned);
    werc_domain::received_media::file_descriptor(&message)
}
use werc_domain::{AppError, AppResult, file::FileAsset};

/// Voice asset lookup result for the desktop UI: when no asset could be
/// recovered, `failure_code`/`failure_message` classify why (no enrolled
/// source, not cached in WeChat's media library, binding mismatch, ...)
/// instead of a silent unsaved state. `xml_attributes` lists only the
/// attribute *names* of the voicemsg element (never values) so a future
/// CDN-download fallback can be designed from verified structure.
#[derive(serde::Serialize)]
pub struct ReceivedVoiceStatus {
    pub asset: Option<FileAsset>,
    pub failure_code: Option<String>,
    pub failure_message: Option<String>,
    /// Failure stage: `locate`（定位消息）/ `check_login`（检查登录）/
    /// `discover_media`（发现媒体库）/ `read_media`（读取媒体库）/
    /// `validate`（校验语音）/ `save`（保存）; `done` on success.
    pub stage: String,
    pub xml_attributes: Vec<String>,
}

/// Map an inner (provider/binding) error code onto the unified voice
/// failure codes. `None` means no specific category applies and the caller
/// keeps its own `VOICE_BACKFILL_*` code; the inner code is always retained
/// in the failure message either way.
fn classify_voice_inner_error(inner: &str) -> Option<&'static str> {
    if inner.contains("SCHEMA") {
        Some("VOICE_DB_SCHEMA_UNSUPPORTED")
    } else if inner.contains("AMBIGUOUS") {
        Some("VOICE_SOURCE_AMBIGUOUS")
    } else if inner.contains("ANCHOR") {
        Some("VOICE_ANCHOR_MISMATCH")
    } else if inner.contains("SILK") {
        Some("VOICE_SILK_INVALID")
    } else if inner.contains("DECRYPT")
        || inner.contains("CIPHER")
        || inner.contains("_KEY")
        || inner.starts_with("KEY_")
    {
        Some("VOICE_DB_DECRYPT_FAILED")
    } else if inner.contains("IDENTITY") || inner.contains("CONTEXT") {
        Some("VOICE_CONTEXT_CHANGED")
    } else if inner.contains("SOURCE_NOT_FOUND")
        || inner.contains("DATABASE_NOT_FOUND")
        || inner.contains("DB_NOT_FOUND")
        || inner.contains("MEDIA_DB")
    {
        Some("VOICE_MEDIA_DB_NOT_FOUND")
    } else if inner.contains("NOT_FOUND") || inner.contains("NOT_CACHED") {
        Some("VOICE_NOT_FOUND")
    } else {
        None
    }
}

/// A classified backfill failure: unified error code/message plus the
/// stage at which recovery stopped.
struct VoiceBackfillFailure {
    error: AppError,
    stage: &'static str,
}

fn voice_failure(stage: &'static str, code: &str, message: String) -> VoiceBackfillFailure {
    VoiceBackfillFailure {
        error: AppError::new(code, &message),
        stage,
    }
}

fn voicemsg_attribute_names(metadata: Option<&str>) -> Vec<String> {
    let Some(xml) = metadata else {
        return Vec::new();
    };
    let Some(start) = xml.find("<voicemsg") else {
        return Vec::new();
    };
    let rest = &xml[start..];
    let Some(end) = rest.find('>') else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for token in rest[..end].split_whitespace().skip(1) {
        if let Some((name, _)) = token.split_once('=') {
            let name = name.trim();
            if !name.is_empty()
                && name.len() <= 64
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && !names.iter().any(|n: &String| n == name)
            {
                names.push(name.to_owned());
            }
        }
        if names.len() >= 32 {
            break;
        }
    }
    names
}

impl Application {
    fn live_file_descriptor(
        &self,
        account: &str,
        view_id: &str,
        local_id: &str,
    ) -> AppResult<(
        zeroize::Zeroizing<String>,
        String,
        werc_domain::received_media::ReceivedFileDescriptor,
    )> {
        let slot = self.live_result.lock().map_err(|_| AppError::internal())?;
        let result = slot
            .as_ref()
            .filter(|r| r.account == account)
            .ok_or_else(|| AppError::new("CURSOR_STALE", "请重新读取在线窗口"))?;
        let binding = self.live_read_binding(account, &result.database)?.0;
        if binding != result.binding {
            return Err(AppError::new("CURSOR_STALE", "来源或身份已变化"));
        }
        let window = result.view.recovery_window(&binding, view_id)?;
        let row = window
            .rows
            .iter()
            .find(|r| r.local_id == local_id)
            .ok_or_else(|| AppError::new("RECEIVED_MEDIA_NOT_FOUND", "此窗口中没有指定附件"))?;
        if row
            .message_type
            .parse::<i64>()
            .map_or(true, |t| t & 0xffffffff != 49)
        {
            return Err(AppError::new(
                "RECEIVED_MEDIA_INVALID",
                "此记录不是普通附件",
            ));
        }
        let message = werc_domain::receive::ReceivedText {
            sequence: 1,
            native_message_id: row.server_id.clone().unwrap_or_else(|| "0".into()),
            message_type: 49,
            text: String::new(),
            metadata: row.metadata_body().map(str::to_owned),
        };
        let descriptor = werc_domain::received_media::file_descriptor(&message)?;
        Ok((result.database.clone(), binding, descriptor))
    }
    pub fn live_file_info_local(
        &self,
        account: &str,
        view_id: &str,
        local_id: &str,
    ) -> AppResult<werc_domain::received_media::ReceivedFileInfo> {
        let (_, _, d) = self.live_file_descriptor(account, view_id, local_id)?;
        Ok(werc_domain::received_media::ReceivedFileInfo {
            file_name: d.file_name.to_string(),
            size: d.media.declared_size,
        })
    }
    pub fn download_live_file_local(
        &self,
        account: &str,
        view_id: &str,
        local_id: &str,
    ) -> AppResult<werc_domain::file::FileContents> {
        let _guard = self
            .received_media_guard
            .try_lock()
            .map_err(|_| AppError::new("RECEIVED_MEDIA_BUSY", "另一个媒体下载仍在进行"))?;
        let (database, binding, descriptor) =
            self.live_file_descriptor(account, view_id, local_id)?;
        let context = self.checked_send_context(account, "filehelper")?;
        let bytes = self
            .provider
            .download_received_file(&context.0, &descriptor.media)?;
        if bytes.len() as u64 != descriptor.media.declared_size {
            return Err(AppError::new(
                "RECEIVED_MEDIA_INVALID",
                "附件完成字节数与声明不符",
            ));
        }
        if self.checked_send_context(account, "filehelper")? != context
            || self.live_read_binding(account, &database)?.0 != binding
        {
            return Err(AppError::new("CURSOR_STALE", "下载期间来源或身份已变化"));
        }
        // Recheck expiry and view replacement before releasing plaintext to the exporter.
        self.live_file_descriptor(account, view_id, local_id)?;
        Ok(werc_domain::file::FileContents {
            file_name: descriptor.file_name.to_string(),
            bytes,
        })
    }

    pub fn received_file_info_local(
        &self,
        account: &str,
        position: i64,
    ) -> AppResult<Option<werc_domain::received_media::ReceivedFileInfo>> {
        if position < 1 {
            return Err(AppError::new("INVALID_ARGUMENT", "观测位置无效"));
        }
        let row = self
            .received_texts_local(account, position - 1, 1)?
            .into_iter()
            .next()
            .filter(|r| r.position == position)
            .ok_or_else(|| AppError::new("RECEIVED_MEDIA_NOT_FOUND", "附件观测不存在"))?;
        Ok(received_file_descriptor(&row.payload).ok().map(|d| {
            werc_domain::received_media::ReceivedFileInfo {
                file_name: d.file_name.to_string(),
                size: d.media.declared_size,
            }
        }))
    }

    pub fn received_voice_file_asset_local(
        &self,
        account: &str,
        position: i64,
    ) -> AppResult<Option<FileAsset>> {
        Ok(self
            .received_voice_status_local(account, position)?
            .asset)
    }

    pub fn received_voice_status_local(
        &self,
        account: &str,
        position: i64,
    ) -> AppResult<ReceivedVoiceStatus> {
        if position < 1 {
            return Err(AppError::new("INVALID_ARGUMENT", "观测位置无效"));
        }
        let row = self
            .received_texts_local(account, position - 1, 1)?
            .into_iter()
            .next()
            .filter(|r| r.position == position)
            .ok_or_else(|| AppError::new("RECEIVED_MEDIA_NOT_FOUND", "语音观测不存在"))?;
        if row.payload.message.message_type != 34 {
            return Err(AppError::new("RECEIVED_MEDIA_INVALID", "此观测不是语音"));
        }
        let Some(link) = self
            .repository
            .received_voice_link(account, &row.payload.id)?
        else {
            // Inline bytes were not captured at receive time. Backfill
            // from WeChat's local media library; classify any failure so
            // the UI and diagnostics log show the exact step that failed.
            let xml_attributes =
                voicemsg_attribute_names(row.payload.message.metadata.as_deref());
            return Ok(match self.backfill_received_voice(account, &row.payload) {
                Ok(asset) => ReceivedVoiceStatus {
                    asset: Some(asset),
                    failure_code: None,
                    failure_message: None,
                    stage: "done".into(),
                    xml_attributes,
                },
                Err(f) => ReceivedVoiceStatus {
                    asset: None,
                    failure_code: Some(f.error.code.clone()),
                    failure_message: Some(f.error.message.clone()),
                    stage: f.stage.into(),
                    xml_attributes,
                },
            });
        };
        let asset = self.repository.file(account, &link.asset_id)?.asset;
        if asset.account_id != account
            || asset.id != link.asset_id
            || link.proof
                != self.send_digest(
                    account,
                    "received-voice-link",
                    &(&row.payload.id, &asset.id, &asset.sha256),
                )?
        {
            return Err(AppError::new(
                "RECEIVED_MEDIA_CORRUPTED",
                "语音关联认证失败",
            ));
        }
        Ok(ReceivedVoiceStatus {
            asset: Some(asset),
            failure_code: None,
            failure_message: None,
            stage: "done".into(),
            xml_attributes: Vec::new(),
        })
    }
    /// Try to recover a received voice from WeChat's local media library by
    /// server ID (the native message ID) and store it as the observation's
    /// encrypted asset. Failures carry a unified VOICE_* code, the stage
    /// that stopped, and the inner VOICE_BACKFILL_* code in the message so
    /// the UI/diagnostics can show exactly where recovery stopped;
    /// the caller keeps the unsaved state and a later retry can succeed.
    fn backfill_received_voice(
        &self,
        account: &str,
        payload: &werc_domain::receive::ReceivedTextPayload,
    ) -> Result<FileAsset, VoiceBackfillFailure> {
        let _guard = self.received_media_guard.try_lock().map_err(|_| {
            voice_failure(
                "locate",
                "VOICE_BACKFILL_BUSY",
                "另一项媒体操作进行中，请重试".into(),
            )
        })?;
        let server_id = payload
            .message
            .native_message_id
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or_else(|| {
                voice_failure(
                    "locate",
                    "VOICE_ANCHOR_MISMATCH",
                    "语音没有可用的服务器消息 ID，无法定位本地媒体（VOICE_BACKFILL_ANCHOR_INVALID）"
                        .into(),
                )
            })?;
        let timestamp = chrono::DateTime::parse_from_rfc3339(&payload.observed_at)
            .map_err(|_| {
                voice_failure(
                    "locate",
                    "VOICE_ANCHOR_MISMATCH",
                    "语音观测时间无效（VOICE_BACKFILL_ANCHOR_INVALID）".into(),
                )
            })?
            .timestamp();
        let username = payload
            .route
            .as_ref()
            .map(|r| r.conversation.clone())
            .or_else(|| (payload.target_id != "filehelper").then(|| payload.target_id.clone()));
        // observed_at is the receive-observation time, not the message
        // create_time stored in VoiceInfo; allow a bounded look-back
        // window while svr_id + conversation stay exact and unique.
        let anchor = werc_domain::live::LiveVoiceAnchor {
            username,
            server_id: server_id.to_string(),
            timestamp,
            timestamp_tolerance: werc_domain::live::LiveVoiceAnchor::MAX_TIMESTAMP_TOLERANCE,
        };
        if anchor.server_key().is_none() {
            return Err(voice_failure(
                "locate",
                "VOICE_ANCHOR_MISMATCH",
                "语音定位参数无效（会话或时间）（VOICE_BACKFILL_ANCHOR_INVALID）".into(),
            ));
        }
        let (context, revision) = self.checked_send_context(account, "filehelper").map_err(|e| {
            voice_failure(
                "check_login",
                "VOICE_CONTEXT_CHANGED",
                format!("当前连接不可用（VOICE_BACKFILL_CONTEXT：{}）", e.code),
            )
        })?;
        if payload.sender_id != context.sender_id {
            return Err(voice_failure(
                "check_login",
                "VOICE_CONTEXT_CHANGED",
                "语音所属登录身份与当前连接不同（VOICE_BACKFILL_IDENTITY_MISMATCH）".into(),
            ));
        }
        let lease = self.browse_lease("received-voice-backfill").map_err(|e| {
            voice_failure(
                "discover_media",
                "VOICE_BACKFILL_LEASE",
                format!("读取租约失败（{}）", e.code),
            )
        })?;
        let sources = self
            .enrolled_message_sources(account, &context.sender_id)
            .map_err(|e| {
                voice_failure(
                    "discover_media",
                    "VOICE_MEDIA_DB_NOT_FOUND",
                    format!("已绑定数据源查询失败（VOICE_BACKFILL_SOURCE_LOOKUP：{}）", e.code),
                )
            })?;
        if sources.is_empty() {
            return Err(voice_failure(
                "discover_media",
                "VOICE_MEDIA_DB_NOT_FOUND",
                "尚无已绑定的微信数据源，无法读取本地媒体库（先完成历史/来源绑定）（VOICE_BACKFILL_NO_ENROLLED_SOURCE）"
                    .into(),
            ));
        }
        let mut last_error: Option<VoiceBackfillFailure> = None;
        let mut saw_not_cached = false;
        for source in sources {
            let fingerprint = match self.live_read_binding(account, &source.database) {
                Ok((_, _, fingerprint)) => fingerprint,
                Err(e) => {
                    last_error = Some(voice_failure(
                        "discover_media",
                        classify_voice_inner_error(&e.code)
                            .unwrap_or("VOICE_BACKFILL_SOURCE_BINDING"),
                        format!("数据源绑定校验失败（VOICE_BACKFILL_SOURCE_BINDING：{}）", e.code),
                    ));
                    continue;
                }
            };
            let silk = match self.provider.read_live_voice(
                account,
                &source.database,
                &fingerprint,
                &anchor,
                &lease.cancel,
            ) {
                Ok(Some(silk)) => silk,
                Ok(None) => {
                    saw_not_cached = true;
                    continue;
                }
                Err(e) => {
                    // Subdivide by the inner code (schema / decrypt / key /
                    // ambiguous / anchor / identity / not-found ...); an
                    // unclassified read failure keeps VOICE_BACKFILL_READ_FAILED
                    // rather than masquerading as "not found".
                    last_error = Some(voice_failure(
                        "read_media",
                        classify_voice_inner_error(&e.code)
                            .unwrap_or("VOICE_BACKFILL_READ_FAILED"),
                        format!("本地媒体库读取失败（VOICE_BACKFILL_READ_FAILED：{}）", e.code),
                    ));
                    continue;
                }
            };
            return self.save_backfilled_voice(account, payload, &context, revision, silk);
        }
        // Media library miss/invalid (e.g. 4.2.2.13 stores non-SILK bytes):
        // fall back to native CDN download via voicemsg voiceurl/aeskey.
        match self.download_voice_fallback(account, payload, &context, revision) {
            Ok(asset) => return Ok(asset),
            Err(dl) => {
                if last_error.is_none() && !saw_not_cached {
                    return Err(dl);
                }
                // Keep media-library classification primary, note download code.
                if let Some(e) = &mut last_error {
                    e.error.message = format!("{}；{}（{}）", e.error.message, dl.error.message, dl.error.code);
                }
            }
        }
        if saw_not_cached {
            return Err(voice_failure(
                "read_media",
                "VOICE_NOT_FOUND",
                "微信本地媒体库中尚无这条语音（在微信里播放后重试）（VOICE_BACKFILL_NOT_CACHED）"
                    .into(),
            ));
        }
        Err(last_error.unwrap_or_else(|| {
            voice_failure(
                "read_media",
                "VOICE_BACKFILL_READ_FAILED",
                "本地媒体库读取失败".into(),
            )
        }))
    }

    fn save_backfilled_voice(
        &self,
        account: &str,
        payload: &werc_domain::receive::ReceivedTextPayload,
        context: &werc_domain::outbox::SendContext,
        revision: i64,
        silk: zeroize::Zeroizing<Vec<u8>>,
    ) -> Result<FileAsset, VoiceBackfillFailure> {
        // Normalize missing framing byte from CDN/media variants.
        let silk: zeroize::Zeroizing<Vec<u8>> = if silk.starts_with(b"#!SILK_V3") {
            let mut v = Vec::with_capacity(silk.len() + 1);
            v.push(2u8);
            v.extend_from_slice(&silk);
            zeroize::Zeroizing::new(v)
        } else {
            silk
        };
        if silk.len() > 262144 || werc_domain::voice::validate_received_voice(&silk).is_err() {
            return Err(voice_failure("validate", "VOICE_SILK_INVALID", "语音数据无效（VOICE_BACKFILL_SILK_INVALID）".into()));
        }
        if self.checked_send_context(account, "filehelper").ok() != Some((context.clone(), revision)) {
            return Err(voice_failure("check_login", "VOICE_CONTEXT_CHANGED", "读取期间连接或身份已变化，请重试（VOICE_BACKFILL_CONTEXT）".into()));
        }
        let name = werc_domain::voice::received_voice_name(&silk);
        let protected = self.encrypt_file_local(account, name, silk.to_vec())
            .map_err(|e| voice_failure("save", "VOICE_BACKFILL_SAVE_FAILED", format!("语音保存失败（{}）", e.code)))?;
        let proof = self.send_digest(account, "received-voice-link", &(&payload.id, &protected.asset.id, &protected.asset.sha256))
            .map_err(|e| voice_failure("save", "VOICE_BACKFILL_SAVE_FAILED", format!("语音关联失败（{}）", e.code)))?;
        self.repository.save_received_voice_file(&protected, &werc_domain::received_media::ReceivedImageBinding {
            observation_id: &payload.id, connection_revision: revision, proof: &proof,
        }).map_err(|e| voice_failure("save", "VOICE_BACKFILL_SAVE_FAILED", format!("语音落库失败（{}）", e.code)))?;
        Ok(protected.asset)
    }
    fn download_voice_fallback(
        &self,
        account: &str,
        payload: &werc_domain::receive::ReceivedTextPayload,
        context: &werc_domain::outbox::SendContext,
        revision: i64,
    ) -> Result<FileAsset, VoiceBackfillFailure> {
        let verified_group = payload.route.as_ref().is_some_and(|r| r.valid_for(&context.sender_id) && r.conversation.ends_with("@chatroom"));
        let mut message = payload.message.clone();
        if message.metadata.is_none() {
            message.metadata = werc_domain::message_card::received_xml(payload).map(str::to_owned);
        }
        let descriptor = werc_domain::received_media::voice_descriptor(&message, verified_group)
            .map_err(|e| voice_failure("download", "VOICE_DOWNLOAD_DESCRIPTOR_INVALID", format!("语音消息无可用下载字段（{}）", e.code)))?;
        let bytes = self.provider.download_received_voice(context, &descriptor.media)
            .map_err(|e| voice_failure("download", "VOICE_DOWNLOAD_FAILED", format!("原生语音下载失败（{}）", e.code)))?;
        self.save_backfilled_voice(account, payload, context, revision, bytes)
    }
    pub fn received_voice_silk_local(
        &self,
        account: &str,
        position: i64,
    ) -> AppResult<zeroize::Zeroizing<Vec<u8>>> {
        let asset = self
            .received_voice_file_asset_local(account, position)?
            .ok_or_else(|| {
                AppError::new("RECEIVED_MEDIA_NOT_FOUND", "没有保存内联语音或缓存已过期")
            })?;
        let mut file = self.decrypt_file_local(account, &asset.id)?;
        // Older inline assets used the .silk name regardless of codec.
        if (file.file_name != "received-voice.silk"
            && file.file_name != werc_domain::voice::received_voice_name(&file.bytes))
            || file.bytes.len() > 262144 {
            return Err(AppError::new(
                "RECEIVED_MEDIA_CORRUPTED",
                "语音格式关联无效",
            ));
        }
        Ok(std::mem::take(&mut file.bytes))
    }
    pub fn received_voice_preview_local(
        &self,
        account: &str,
        position: i64,
    ) -> AppResult<zeroize::Zeroizing<Vec<u8>>> {
        let silk = self.received_voice_silk_local(account, position)?;
        self.provider.decode_received_voice(&silk)
    }

    pub fn received_image_file_asset_local(
        &self,
        account: &str,
        position: i64,
    ) -> AppResult<Option<FileAsset>> {
        if position < 1 {
            return Err(AppError::new("INVALID_ARGUMENT", "观测位置无效"));
        }
        let row = self
            .received_texts_local(account, position - 1, 1)?
            .into_iter()
            .next()
            .filter(|r| r.position == position)
            .ok_or_else(|| AppError::new("RECEIVED_MEDIA_NOT_FOUND", "图片观测不存在"))?;
        if row.payload.message.message_type != 3 {
            return Err(AppError::new("RECEIVED_MEDIA_INVALID", "此观测不是图片"));
        }
        let Some(link) = self
            .repository
            .received_image_link(account, &row.payload.id)?
        else {
            return Ok(None);
        };
        let asset = self.repository.file(account, &link.asset_id)?.asset;
        if asset.account_id != account
            || asset.id != link.asset_id
            || link.proof
                != self.send_digest(
                    account,
                    "received-image-link",
                    &(&row.payload.id, &asset.id, &asset.sha256),
                )?
        {
            return Err(AppError::new(
                "RECEIVED_MEDIA_CORRUPTED",
                "图片关联认证失败",
            ));
        }
        Ok(Some(asset))
    }
    pub fn received_image_preview_local(
        &self,
        account: &str,
        position: i64,
    ) -> AppResult<zeroize::Zeroizing<Vec<u8>>> {
        let asset = self
            .received_image_file_asset_local(account, position)?
            .ok_or_else(|| AppError::new("RECEIVED_MEDIA_NOT_FOUND", "尚未下载图片或已过期"))?;
        let mut file = self.decrypt_file_local(account, &asset.id)?;
        if file.file_name != "received-image.png" {
            return Err(AppError::new(
                "RECEIVED_MEDIA_CORRUPTED",
                "图片格式关联无效",
            ));
        }
        Ok(std::mem::take(&mut file.bytes))
    }
    /// Download an authenticated stored image observation from the currently
    /// bound native identity. No raw XML/credentials/path supplied by the caller.
    pub fn receive_image_file_local(&self, account: &str, position: i64) -> AppResult<FileAsset> {
        let _guard = self
            .received_media_guard
            .try_lock()
            .map_err(|_| AppError::new("RECEIVED_MEDIA_BUSY", "另一个媒体下载仍在进行"))?;
        if position < 1 {
            return Err(AppError::new("INVALID_ARGUMENT", "观测位置无效"));
        }
        if let Some(asset) = self.received_image_file_asset_local(account, position)? {
            return Ok(asset);
        }
        let (context, revision) = self.checked_send_context(account, "filehelper")?;
        let row = self
            .received_texts_local(account, position - 1, 1)?
            .into_iter()
            .next()
            .filter(|r| r.position == position)
            .ok_or_else(|| AppError::new("RECEIVED_MEDIA_NOT_FOUND", "图片观测不存在"))?;
        if row.payload.sender_id != context.sender_id {
            return Err(AppError::new(
                "RECEIVE_CONTEXT_CHANGED",
                "观测所属登录身份与当前连接不同",
            ));
        }
        let verified_group = row.payload.route.as_ref().is_some_and(|route| {
            route.valid_for(&context.sender_id) && route.conversation.ends_with("@chatroom")
        });
        let descriptor = werc_domain::received_media::image_descriptor_in_conversation(
            &row.payload.message,
            verified_group,
        )?;
        let bytes = self
            .provider
            .download_received_image(&context, &descriptor)?;
        if bytes.is_empty()
            || bytes.len() as u64 > werc_domain::received_media::RECEIVED_MEDIA_MAX_BYTES
            || self.checked_send_context(account, "filehelper")? != (context.clone(), revision)
        {
            return Err(AppError::new(
                "RECEIVE_CONTEXT_CHANGED",
                "图片下载期间连接或大小发生变化",
            ));
        }
        let (_, canonical) = werc_domain::image::canonical_received_png(&bytes)?;
        if self.checked_send_context(account, "filehelper")? != (context, revision) {
            return Err(AppError::new(
                "RECEIVE_CONTEXT_CHANGED",
                "图片解码期间连接发生变化",
            ));
        }
        // Store only a fully decoded, metadata-free static PNG. No send draft
        // or approval is created by receiving media.
        let protected =
            self.encrypt_file_local(account, "received-image.png", canonical.to_vec())?;
        let proof = self.send_digest(
            account,
            "received-image-link",
            &(
                &row.payload.id,
                &protected.asset.id,
                &protected.asset.sha256,
            ),
        )?;
        self.repository.save_received_image_file(
            &protected,
            &werc_domain::received_media::ReceivedImageBinding {
                observation_id: &row.payload.id,
                connection_revision: revision,
                proof: &proof,
            },
        )?;
        Ok(protected.asset)
    }
    pub fn received_file_asset_local(
        &self,
        account: &str,
        position: i64,
    ) -> AppResult<Option<FileAsset>> {
        if position < 1 {
            return Err(AppError::new("INVALID_ARGUMENT", "观测位置无效"));
        }
        let row = self
            .received_texts_local(account, position - 1, 1)?
            .into_iter()
            .next()
            .filter(|r| r.position == position)
            .ok_or_else(|| AppError::new("RECEIVED_MEDIA_NOT_FOUND", "附件观测不存在"))?;
        if row.payload.message.message_type != 49 {
            return Err(AppError::new("RECEIVED_MEDIA_INVALID", "此观测不是附件"));
        }
        let Some(link) = self
            .repository
            .received_file_link(account, &row.payload.id)?
        else {
            return Ok(None);
        };
        let asset = self.repository.file(account, &link.asset_id)?.asset;
        if asset.account_id != account
            || asset.id != link.asset_id
            || link.proof
                != self.send_digest(
                    account,
                    "received-file-link",
                    &(&row.payload.id, &asset.id, &asset.sha256),
                )?
        {
            return Err(AppError::new(
                "RECEIVED_MEDIA_CORRUPTED",
                "附件关联认证失败",
            ));
        }
        Ok(Some(asset))
    }
    pub fn receive_file_local(&self, account: &str, position: i64) -> AppResult<FileAsset> {
        let _guard = self
            .received_media_guard
            .try_lock()
            .map_err(|_| AppError::new("RECEIVED_MEDIA_BUSY", "另一个媒体下载仍在进行"))?;
        if position < 1 {
            return Err(AppError::new("INVALID_ARGUMENT", "观测位置无效"));
        }
        if let Some(asset) = self.received_file_asset_local(account, position)? {
            return Ok(asset);
        }
        let (context, revision) = self.checked_send_context(account, "filehelper")?;
        let row = self
            .received_texts_local(account, position - 1, 1)?
            .into_iter()
            .next()
            .filter(|r| r.position == position)
            .ok_or_else(|| AppError::new("RECEIVED_MEDIA_NOT_FOUND", "附件观测不存在"))?;
        if row.payload.sender_id != context.sender_id {
            return Err(AppError::new(
                "RECEIVE_CONTEXT_CHANGED",
                "观测所属登录身份与当前连接不同",
            ));
        }
        let descriptor = received_file_descriptor(&row.payload)?;
        let bytes = self
            .provider
            .download_received_file(&context, &descriptor.media)?;
        if bytes.len() as u64 != descriptor.media.declared_size
            || bytes.len() as u64 > werc_domain::received_media::RECEIVED_MEDIA_MAX_BYTES
            || self.checked_send_context(account, "filehelper")? != (context.clone(), revision)
        {
            return Err(AppError::new(
                "RECEIVE_CONTEXT_CHANGED",
                "附件下载期间连接或大小发生变化",
            ));
        }

        // Save exact attachment bytes without executing or previewing them.
        let protected = self.encrypt_file_local(account, &descriptor.file_name, bytes.to_vec())?;
        let proof = self.send_digest(
            account,
            "received-file-link",
            &(
                &row.payload.id,
                &protected.asset.id,
                &protected.asset.sha256,
            ),
        )?;
        self.repository.save_received_file(
            &protected,
            &werc_domain::received_media::ReceivedImageBinding {
                observation_id: &row.payload.id,
                connection_revision: revision,
                proof: &proof,
            },
        )?;
        Ok(protected.asset)
    }
    pub fn received_file_content_local(
        &self,
        account: &str,
        position: i64,
    ) -> AppResult<werc_domain::file::FileContents> {
        let asset = self
            .received_file_asset_local(account, position)?
            .ok_or_else(|| AppError::new("RECEIVED_MEDIA_NOT_FOUND", "尚未下载附件或缓存已过期"))?;
        self.decrypt_file_local(account, &asset.id)
    }
}

#[cfg(test)]
mod voice_status_tests {
    use super::{classify_voice_inner_error, voicemsg_attribute_names};
    #[test]
    fn attribute_names_only_no_values() {
        let xml = "<msg><voicemsg voicelength=\"3000\" length=\"123\" fromusername=\"wxid_x\" /></msg>";
        assert_eq!(voicemsg_attribute_names(Some(xml)), vec!["voicelength", "length", "fromusername"]);
        assert!(voicemsg_attribute_names(None).is_empty());
        assert!(voicemsg_attribute_names(Some("<msg><img /></msg>")).is_empty());
    }
    #[test]
    fn inner_codes_map_to_unified_voice_codes() {
        let cases = [
            ("LIVE_VOICE_SCHEMA_UNSUPPORTED", "VOICE_DB_SCHEMA_UNSUPPORTED"),
            ("KEY_NOT_FOUND", "VOICE_DB_DECRYPT_FAILED"),
            ("MEDIA_DECRYPT_FAILED", "VOICE_DB_DECRYPT_FAILED"),
            ("LIVE_VOICE_AMBIGUOUS", "VOICE_SOURCE_AMBIGUOUS"),
            ("LIVE_VOICE_ANCHOR_INVALID", "VOICE_ANCHOR_MISMATCH"),
            ("NATIVE_CONTEXT_CHANGED", "VOICE_CONTEXT_CHANGED"),
            ("LIVE_SOURCE_IDENTITY_MISMATCH", "VOICE_CONTEXT_CHANGED"),
            ("SOURCE_NOT_FOUND", "VOICE_MEDIA_DB_NOT_FOUND"),
            ("MESSAGE_NOT_FOUND", "VOICE_NOT_FOUND"),
        ];
        for (inner, expected) in cases {
            assert_eq!(classify_voice_inner_error(inner), Some(expected), "{inner}");
        }
        // Unclassified read failures keep VOICE_BACKFILL_READ_FAILED upstream.
        assert_eq!(classify_voice_inner_error("LIVE_VOICE_TIMEOUT"), None);
        assert_eq!(classify_voice_inner_error("QUERY_CANCELED"), None);
    }
}
