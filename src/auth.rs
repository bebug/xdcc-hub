//! NickServ authentication: build the IDENTIFY / REGISTER command from the config templates.
//!
//! Passwords never live in the config file; they come from the environment
//! (`XDCC_HUB_PASS_<SERVER_ID>`, id upper-cased, non-alphanumerics -> `_`).

use crate::config::Auth;
use crate::irc::Message;
use anyhow::{Context, Result, bail};

/// Name of the environment variable holding the NickServ password of server `id`.
pub fn password_env_var(server_id: &str) -> String {
    let id: String = server_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("XDCC_HUB_PASS_{id}")
}

fn check_value(name: &str, v: &str) -> Result<()> {
    if v.is_empty() || v.chars().any(char::is_control) {
        bail!("{name} is empty or contains control characters");
    }
    Ok(())
}

fn render(template: &str, vars: &[(&str, &str)]) -> Result<Message> {
    let mut line = template.to_string();
    for (k, v) in vars {
        check_value(k, v)?;
        line = line.replace(&format!("{{{k}}}"), v);
    }
    Message::parse(&line).context("auth command template is not a valid IRC line")
}

/// The IDENTIFY message for `auth`, or `None` when the method is `none`.
/// `account` is the nick used to log in.
pub fn identify_message(auth: &Auth, account: &str, password: &str) -> Result<Option<Message>> {
    if auth.method != "nickserv" {
        return Ok(None);
    }
    let tpl = auth
        .identify_command
        .as_deref()
        .unwrap_or("PRIVMSG NickServ :IDENTIFY {account} {password}");
    render(tpl, &[("account", account), ("password", password)]).map(Some)
}

/// The REGISTER message (only if `auto_register` is enabled and a template is configured).
pub fn register_message(auth: &Auth, password: &str) -> Result<Option<Message>> {
    if auth.method != "nickserv" || !auth.auto_register {
        return Ok(None);
    }
    let tpl = auth
        .register_command
        .as_deref()
        .context("auto_register needs register_command")?;
    let email = auth.email.as_deref().context("auto_register needs email")?;
    render(tpl, &[("password", password), ("email", email)]).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nickserv() -> Auth {
        Auth {
            method: "nickserv".into(),
            ..Auth::default()
        }
    }

    #[test]
    fn env_var_name() {
        assert_eq!(password_env_var("example-net"), "XDCC_HUB_PASS_EXAMPLE_NET");
    }

    #[test]
    fn identify_default_template() {
        let m = identify_message(&nickserv(), "me", "s3cret")
            .unwrap()
            .unwrap();
        assert_eq!(m.command, "PRIVMSG");
        assert_eq!(m.params, ["NickServ", "IDENTIFY me s3cret"]);
    }

    #[test]
    fn none_method_sends_nothing() {
        assert!(
            identify_message(&Auth::default(), "me", "x")
                .unwrap()
                .is_none()
        );
        assert!(register_message(&Auth::default(), "x").unwrap().is_none());
        // nickserv but auto_register off
        assert!(register_message(&nickserv(), "x").unwrap().is_none());
    }

    #[test]
    fn register_uses_template_and_email() {
        let a = Auth {
            auto_register: true,
            register_command: Some("PRIVMSG NickServ :REGISTER {password} {email}".into()),
            email: Some("a@b.invalid".into()),
            ..nickserv()
        };
        let m = register_message(&a, "pw").unwrap().unwrap();
        assert_eq!(m.params[1], "REGISTER pw a@b.invalid");
        let a = Auth { email: None, ..a };
        assert!(register_message(&a, "pw").is_err());
    }

    #[test]
    fn rejects_injection_and_empty() {
        let a = nickserv();
        assert!(identify_message(&a, "me", "pw\r\nQUIT :x").is_err());
        assert!(identify_message(&a, "me\n", "pw").is_err());
        assert!(identify_message(&a, "me", "").is_err());
    }
}
