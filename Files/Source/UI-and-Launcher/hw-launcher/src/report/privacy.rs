//! Shared by both exports and the local log view. Never try to edit a binary attachment.
use std::sync::LazyLock;

use regex_automata::meta::Regex;

// Mask the entire line, including escaped JSON, query strings and values containing spaces.
static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new_many(&[
        r"(?i)authorization|authentication|basic\s+[a-z0-9+/]{8,}|bearer|cookie|token|password|passwd|passphrase|secret|credential|ticket|api[-_ ]?key|session[-_ ]?(id|key)|private[-_ ]?key|client[-_ ]?key|access[-_ ]?key",
        r#"(?i)(auth|pwd|session|key|login|uid|user|player|name|email|profile|signature|sid|jwt|code_verifier)[\\'"\s]*[:=]"#,
        r"(?i)account|user[-_ ]?(id|name)|player[-_ ]?(id|name)|nickname|steam[-_ ]?(id|user)|computername|machine[-_ ]?id|device[-_ ]?id",
        r"账号|帐号|令牌|密钥|密码|用户名|玩家名|昵称|电脑名|凭证",
    ])
    .expect("static credential patterns")
});

static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new_many(&[
        r"(?i)[a-z]:\\|(?-u:\b)[a-z]:/|\\\\|/(users|home)/|file:/|%5c|%2f|https?://\S*[?@]",
        r"(?i)\S+@\S+\.\S+|[0-9]{15,}|eyJ[a-z0-9_-]{8,}\.|[a-z0-9_-]{32,}",
    ])
    .expect("static privacy patterns")
});

// On a hidden line only retain known diagnostic fields, never arbitrary text around them.
static DIAGNOSTIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:version\.dll|hw_patch\.ini|doorstop_config\.ini|local_save\.db|0x[0-9a-f]{8})\b|(?:os error|error(?:[ _-]?code)?|hresult|win32|错误码|错误代码|错误|HTTP|status)[ :=：#-]*(?:0x[0-9a-f]{1,8}|[0-9]{1,10})\b|(?:build(?:id)?|version|版本号?|版本)[ :=：v]*[0-9]{1,10}(?:\.[0-9]{1,6}){0,3}\b")
        .expect("static diagnostic fields")
});

pub(super) struct Privacy {
    names: Vec<String>,
}

impl Privacy {
    pub(super) fn new(nickname: String) -> Self {
        let env = |name| std::env::var(name).unwrap_or_default();
        let names =
            [env("USERPROFILE"), env("USERNAME"), env("COMPUTERNAME"), hw_server::DEFAULT_ACCOUNT.to_owned(), nickname]
                .into_iter()
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_lowercase())
                .collect();
        Self { names }
    }

    fn contains_name(&self, line: &str) -> bool {
        let lower = line.to_lowercase();
        self.names.iter().any(|name| {
            if name.len() == 1 {
                lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| word == name)
            } else {
                lower.contains(name)
            }
        })
    }

    pub(super) fn clean(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut continuation = false;
        for line in text.lines() {
            if !out.is_empty() {
                out.push_str("\r\n");
            }
            let credential = CREDENTIAL.is_match(line);
            let private = credential || PRIVATE.is_match(line) || self.contains_name(line);
            if private || continuation {
                out.push_str("〔已隐藏〕");
                if !continuation {
                    for field in DIAGNOSTIC.find_iter(line).take(8) {
                        let value = &line[field.range()];
                        // A bare hexadecimal value may itself be the token.
                        let bare_hex = value.starts_with("0x") || value.starts_with("0X");
                        if !(self.contains_name(value) || credential && bare_hex) {
                            out.push(' ');
                            out.push_str(value);
                        }
                    }
                }
            } else {
                out.push_str(line);
            }
            let trimmed = line.trim_end();
            continuation = (private
                && (trimmed.ends_with([':', '=', '：']) || trimmed.to_ascii_lowercase().ends_with("bearer")))
                || (continuation && trimmed.is_empty());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_and_paths_hide_values_but_preserve_diagnostics() {
        let p = Privacy { names: vec!["安".into(), "müller".into(), "a".into()] };
        for example in [
            r#"{"access_token":"SAMPLE"}"#,
            r#"\"sessionId\":\"SAMPLE\""#,
            "Authorization: Bearer\nSAMPLE",
            "Cookie: sid=SAMPLE; other=value",
            "Authentication: Basic SAMPLE",
            "代理报错D:/Plugins/SAMPLE/test",
            "account_id: SAMPLE",
            "用户名 SAMPLE",
            "76561198000000001 SAMPLE",
            r"\\host\SAMPLE\file",
            "c:/Users/SAMPLE/file",
            r"游戏位置D:\SAMPLE\game",
            "https://example.invalid/?id=SAMPLE",
            "mÜLLER SAMPLE",
            "安 SAMPLE",
            "a SAMPLE",
            "SAMPLE@example.invalid",
        ] {
            assert!(!p.clean(example).contains("SAMPLE"), "{example}");
        }
        let cleaned = p.clean(r"error 5 C:\Users\Guest\version.dll (os error 32) version 1.61.3 0x80070005");
        for detail in ["error 5", "version.dll", "os error 32", "version 1.61.3", "0x80070005"] {
            assert!(cleaned.contains(detail), "{cleaned}");
        }
        assert_eq!(p.clean("game build 27643473"), "game build 27643473");
        assert_eq!(p.clean("token=0xDEADBEEF os error 5"), "〔已隐藏〕 os error 5");
    }
}
