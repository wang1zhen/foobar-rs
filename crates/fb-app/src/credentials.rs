//! 远程服务器凭据在系统钥匙串里的存取格式。
//!
//! 真正的读写由窗口壳通过 GPUI 完成（Secret Service / Keychain / Credential
//! Manager）；设置文件只记服务器地址，从不包含密码或 API Key。

use serde::{Deserialize, Serialize};

/// 不实现 `Debug`，避免凭据进入日志。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    pub username: String,
    pub password: String,
    pub api_key: String,
}

impl Login {
    pub fn to_secret(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    pub fn from_secret(secret: &[u8]) -> Option<Self> {
        serde_json::from_slice(secret).ok()
    }

    /// 钥匙串条目上可见的账号名。
    pub fn account(&self) -> &str {
        if self.username.is_empty() {
            "api-key"
        } else {
            &self.username
        }
    }
}

/// 等窗口壳执行的钥匙串操作。
pub enum CredentialRequest {
    Load {
        server: String,
    },
    Save {
        server: String,
        /// 钥匙串条目上可见的账号名。
        account: String,
        secret: Vec<u8>,
    },
    Forget {
        server: String,
    },
}

/// 钥匙串条目的键；加前缀以免和其他程序为同一网址保存的条目混淆。
pub fn keychain_url(server: &str) -> String {
    format!("foobar-rs+{server}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_round_trips_and_rejects_foreign_data() {
        let login = Login {
            username: "alice".into(),
            password: " p\"w ".into(),
            api_key: String::new(),
        };
        assert!(Login::from_secret(&login.to_secret()) == Some(login.clone()));
        assert_eq!(login.account(), "alice");
        assert!(Login::from_secret(b"plain password").is_none());
    }
}
