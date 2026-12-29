use super::*;
use werc_application::backfill::AutomaticLivePage;

/// 打开实时读取窗口（自动发现当前账号消息来源），只返回窗口标识，
/// 不返回任何消息行。窗口随后可用于 /moments/live、/sessions/live 等
/// 要求 view_id 的接口；各接口仍按自身 scope 鉴权，所以这里接受
/// moments:read 或 sessions:read 任一即可，后台令牌只配其一也能用。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    account_id: String,
    request_id: Option<String>,
    #[serde(default)]
    single: bool,
}

#[derive(serde::Serialize)]
pub(super) struct Prepared {
    view_id: String,
    expires_in_seconds: u64,
    mode: &'static str,
}

fn authorize(p: &Principal, account: &str) -> Result<(), ApiError> {
    if p.require("moments:read").is_err() && p.require("sessions:read").is_err() {
        return Err(AppError::new(
            "FORBIDDEN",
            "令牌没有此操作的权限（需要 moments:read 或 sessions:read）",
        )
        .into());
    }
    p.require_account(account)?;
    Ok(())
}

fn request_key(p: &Principal, account: &str, id: Option<&str>) -> Result<String, ApiError> {
    let id = match id {
        Some(id) => {
            if !(16..=80).contains(&id.len())
                || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return Err(AppError::new("INVALID_ARGUMENT", "查询标识格式无效").into());
            }
            id.to_owned()
        }
        None => Uuid::new_v4().to_string(),
    };
    Ok(werc_application::token_digest(
        &serde_json::to_string(&("live-prepare", &p.id, account, &id))
            .map_err(|_| AppError::internal())?,
    ))
}

fn summarize(page: AutomaticLivePage) -> Prepared {
    match page {
        AutomaticLivePage::Single(page) => Prepared {
            view_id: page.view_id,
            expires_in_seconds: page.expires_in_seconds,
            mode: page.mode,
        },
        AutomaticLivePage::Multiple(page) => Prepared {
            view_id: page.view_id,
            expires_in_seconds: page.expires_in_seconds,
            mode: page.mode,
        },
    }
}

pub(super) async fn prepare(
    State(state): State<ApiState>,
    axum::Extension(p): axum::Extension<Principal>,
    headers: HeaderMap,
    Json(input): Json<Input>,
) -> Result<Json<Prepared>, ApiError> {
    authorize(&p, &input.account_id)?;
    let request = request_key(&p, &input.account_id, input.request_id.as_deref())?;
    let secret = bearer(&headers)?.to_owned();
    let app = state.application.clone();
    let account = input.account_id.clone();
    let page = local_work(state.application, move |app| {
        app.prepare_automatic_live_local(&input.account_id, &request, input.single)
    })
    .await?;
    // 输出前重新鉴权，与 moments/sessions 接口一致（防窗口打开期间撤权）。
    authorize(&app.authenticate(&secret)?, &account)?;
    Ok(Json(summarize(page)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn principal(scopes: &[&str]) -> Principal {
        Principal {
            id: "token-1".into(),
            account_ids: vec!["acct-1".into()],
            scopes: scopes.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn either_read_scope_is_enough_but_account_is_required() {
        assert!(authorize(&principal(&["moments:read"]), "acct-1").is_ok());
        assert!(authorize(&principal(&["sessions:read"]), "acct-1").is_ok());
        assert!(authorize(&principal(&["contacts:read"]), "acct-1").is_err());
        assert!(authorize(&principal(&[]), "acct-1").is_err());
        assert!(authorize(&principal(&["moments:read"]), "acct-2").is_err());
    }

    #[test]
    fn request_id_is_optional_and_validated() {
        let p = principal(&["moments:read"]);
        assert!(request_key(&p, "acct-1", None).is_ok());
        assert!(request_key(&p, "acct-1", Some("1234567890abcdef")).is_ok());
        assert!(request_key(&p, "acct-1", Some("short")).is_err());
        assert!(request_key(&p, "acct-1", Some("has space in it......")).is_err());
    }

    #[test]
    fn summary_drops_message_rows() {
        let single = summarize(AutomaticLivePage::Single(
            werc_application::live_view::LivePage {
                view_id: "view-single".into(),
                rows: Vec::new(),
                older: None,
                newer: None,
                continuation: None,
                older_source_rows_outside_window: false,
                expires_in_seconds: 119,
                mode: "single",
            },
        ));
        assert_eq!(single.view_id, "view-single");
        assert_eq!(single.expires_in_seconds, 119);
        assert_eq!(single.mode, "single");

        let multiple = summarize(AutomaticLivePage::Multiple(
            werc_application::live_multi_view::MultiLivePage {
                view_id: "view-multi".into(),
                rows: Vec::new(),
                source_count: 3,
                older: None,
                newer: None,
                continuation: None,
                expires_in_seconds: 118,
                mode: "multiple",
                source_snapshot_atomic: true,
            },
        ));
        assert_eq!(multiple.view_id, "view-multi");
        assert_eq!(multiple.expires_in_seconds, 118);
        assert_eq!(multiple.mode, "multiple");
    }
}
