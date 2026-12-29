use crate::Application;
use werc_domain::{AppError, AppResult, current::CurrentConnection};

impl Application {
    pub fn current_connection_local(&self) -> AppResult<CurrentConnection> {
        self.repository.current_connection()
    }
    pub fn select_current_connection_local(
        &self,
        account: &str,
        revision: &str,
        confirmed: bool,
    ) -> AppResult<CurrentConnection> {
        if !confirmed {
            return Err(AppError::new(
                "CONSENT_REQUIRED",
                "需要确认唯一当前来源；其他旧资料仅作归档",
            ));
        }
        self.setup_pause_local()?;
        self.repository
            .select_current_connection(account, revision)?;
        self.current_connection_local()
    }
    /// Gate for native connect. The account identity is the security
    /// boundary: a different (or not yet selected) current account is
    /// rejected. A stale revision for the *same* account is not: after
    /// a WeChat upgrade the connect flow refreshes the binding (new DLL
    /// fingerprint / scanned profile) between the UI snapshot and the
    /// connect call, and that must not block reconnecting the same
    /// account. Login identity is still verified downstream
    /// by the native provider before readiness is exposed.
    pub fn ensure_native_connect_slot_local(
        &self,
        account: &str,
        revision: &str,
    ) -> AppResult<CurrentConnection> {
        let slot = self.repository.current_connection()?;
        validate_native_connect_slot(&slot, account, revision)?;
        Ok(slot)
    }
    pub(crate) fn ensure_current_connection(&self, account: &str) -> AppResult<()> {
        if self.repository.current_connection()?.account_id.as_deref() != Some(account) {
            return Err(AppError::new(
                "CURRENT_CONNECTION_REQUIRED",
                "此资料仅供归档浏览，不能连接或继续来源操作",
            ));
        }
        Ok(())
    }
}

fn validate_native_connect_slot(
    slot: &CurrentConnection,
    account: &str,
    _revision: &str,
) -> AppResult<()> {
    if slot.selection_required || slot.account_id.as_deref() != Some(account) {
        return Err(AppError::new("CONNECTION_CHANGED", "当前微信配置已变化"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(account: Option<&str>, revision: &str, selection_required: bool) -> CurrentConnection {
        CurrentConnection {
            account_id: account.map(str::to_owned),
            revision: revision.into(),
            selection_required,
            identity_verified: false,
        }
    }

    #[test]
    fn same_account_with_stale_revision_may_connect_after_upgrade() {
        // UI snapshot revision predates the binding refresh that a
        // WeChat upgrade (new fingerprint / scanned profile) triggers.
        assert!(validate_native_connect_slot(&slot(Some("acct"), "7", false), "acct", "3").is_ok());
        assert!(validate_native_connect_slot(&slot(Some("acct"), "7", false), "acct", "7").is_ok());
    }

    #[test]
    fn different_or_unselected_account_is_rejected() {
        assert_eq!(
            validate_native_connect_slot(&slot(Some("other"), "7", false), "acct", "7")
                .unwrap_err()
                .code,
            "CONNECTION_CHANGED"
        );
        assert_eq!(
            validate_native_connect_slot(&slot(None, "7", true), "acct", "7")
                .unwrap_err()
                .code,
            "CONNECTION_CHANGED"
        );
        assert_eq!(
            validate_native_connect_slot(&slot(Some("acct"), "7", true), "acct", "7")
                .unwrap_err()
                .code,
            "CONNECTION_CHANGED"
        );
    }
}
