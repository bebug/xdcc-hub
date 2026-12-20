//! NickServ authentication: build the IDENTIFY / REGISTER command from the config templates.
//!
//! Passwords never live in the config file. Default: a generated throw-away account in
//! `accounts.json` (see `accounts.rs`). Optional override: the environment variable
//! `XDCC_HUB_PASS_<SERVER_ID>` (id upper-cased, non-alphanumerics -> `_`).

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
pub fn register_message(auth: &Auth, account: &str, password: &str) -> Result<Option<Message>> {
    if auth.method != "nickserv" || !auth.auto_register {
        return Ok(None);
    }
    // defaults fit most networks (Anope, Atheme variants, `REGISTER <password> <email>`)
    let tpl = auth
        .register_command
        .as_deref()
        .unwrap_or("PRIVMSG NickServ :REGISTER {password} {email}");
    // a made-up address per account (`.invalid` never exists), so a shared config needs no address
    let email = auth
        .email
        .as_deref()
        .unwrap_or("{account}@example.invalid")
        .replace("{account}", account)
        .replace("{nick}", account);
    render(
        tpl,
        &[
            ("account", account),
            ("password", password),
            ("email", &email),
        ],
    )
    .map(Some)
}

// ---------------------------------------------------------------------------------------------
// Login flow: accounts.json (generated throw-away account) -> REGISTER -> IDENTIFY
// ---------------------------------------------------------------------------------------------

use crate::accounts::AccountStore;
use crate::client::Client;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthState {
    /// `auth.method == "none"`
    Skipped,
    Identified,
    Registered,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    Ok,
    Err(String),
    /// "You must have been using this nick for at least 30 seconds": try again after N seconds.
    Wait(u64),
}

/// Interpret a server message as the outcome of REGISTER/IDENTIFY, if it is one.
pub fn classify(m: &Message) -> Option<Reply> {
    let from_ns = m.nick().is_some_and(|n| n.eq_ignore_ascii_case("NickServ"));
    if m.command == "900" {
        return Some(Reply::Ok); // RPL_LOGGEDIN
    }
    if !(from_ns && (m.command == "NOTICE" || m.command == "PRIVMSG")) {
        return None;
    }
    let text = m.params.last()?.to_lowercase();
    const ERR: &[&str] = &[
        "incorrect",
        "invalid",
        "already",
        "not registered",
        "n't registered", // "Nick foo isn't registered." (Anope)
        "could not",
        "failed",
        "not allowed",
        "disabled",
        "verif",
        "cannot",
        "can't",
        "not logged",
        "syntax",
        "insufficient",
        "unknown command",
        "not enough",
    ];
    const OK: &[&str] = &[
        "now logged in",
        "account created",
        "successfully registered",
        "you are now identified",
        "password accepted",
        "successfully identified",
    ];
    if text.contains("at least") && text.contains("second") {
        let n = text
            .split(|c: char| !c.is_ascii_digit())
            .find_map(|d| d.parse::<u64>().ok())
            .unwrap_or(30);
        return Some(Reply::Wait(n.min(600)));
    }
    // A greeting/hint that says how to register is not an answer to anything ("Your nickname is not
    // registered. To register it, use: /msg NickServ REGISTER password email" on SceneP2P, sent
    // when we connect): keep waiting for the real reply instead of calling it a failure.
    const HINT: &[&str] = &["to register it", "to register your", "to register this"];
    if HINT.iter().any(|w| text.contains(w)) {
        return None;
    }
    if ERR.iter().any(|w| text.contains(w)) {
        return Some(Reply::Err(m.params.last()?.clone()));
    }
    // "Nickname foo registered." (Anope/Atheme variants) - but not "This nickname is registered and protected"
    let just_registered = text.contains("registered")
        && !text.contains("is registered")
        && !text.contains("protected");
    (just_registered || OK.iter().any(|w| text.contains(w))).then_some(Reply::Ok)
}

/// Sit out `d` while still answering the server's PINGs (and logging what NickServ says).
async fn keep_alive(c: &mut Client, d: Duration) -> Result<()> {
    let until = tokio::time::Instant::now() + d;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(until) => return Ok(()),
            m = c.next_message() => {
                m?.context("connection closed while waiting to register")?;
            }
        }
    }
}

/// Wait for NickServ's verdict. Every NickServ message is logged (with the password blanked out),
/// so an answer the app does not understand is still visible in the log.
async fn wait_reply(c: &mut Client, wait: Duration, password: &str) -> Result<Reply> {
    let fut = async {
        loop {
            let m = c
                .next_message()
                .await?
                .context("connection closed while waiting for NickServ")?;
            if m.nick().is_some_and(|n| n.eq_ignore_ascii_case("NickServ")) {
                let text = m.params.last().map(String::as_str).unwrap_or("");
                tracing::info!("NickServ: {}", text.replace(password, "<password>"));
            }
            if let Some(r) = classify(&m) {
                return anyhow::Ok(r);
            }
        }
    };
    tokio::time::timeout(wait, fut).await.map_err(|_| {
        anyhow::anyhow!(
            "no usable reply from NickServ within {} ms (see the NickServ lines in the log)",
            wait.as_millis()
        )
    })?
}

/// Log in on an already registered connection (after 001, before JOIN).
///
/// Account source: `XDCC_HUB_PASS_<ID>` (optional override) or `accounts.json`. With
/// `auto_register` a missing account is generated and saved first, then registered.
pub async fn authenticate(
    c: &mut Client,
    server_id: &str,
    auth: &Auth,
    store: &Mutex<AccountStore>,
) -> Result<AuthState> {
    if auth.method != "nickserv" {
        return Ok(AuthState::Skipped);
    }
    let wait = Duration::from_millis(auth.wait_for_identify_ms.unwrap_or(5000));
    let nick = c.nick.clone();

    let (account, password, registered) = if let Ok(pw) = std::env::var(password_env_var(server_id))
    {
        (nick.clone(), pw, true)
    } else {
        let mut st = store.lock().unwrap();
        match st.get(server_id).cloned() {
            Some(a) => (a.account, a.password, a.registered),
            None if auth.auto_register => {
                let a = st.create(server_id, &nick)?; // saved BEFORE REGISTER is sent
                (a.account, a.password, false)
            }
            None => bail!("server '{server_id}': no account and auto_register is off"),
        }
    };

    if !registered && auth.auto_register {
        let reg =
            register_message(auth, &account, &password)?.context("register_command missing")?;
        let mut waited = 0;
        loop {
            c.send(&reg).await?;
            match wait_reply(c, wait, &password).await? {
                Reply::Ok => {
                    store.lock().unwrap().mark_registered(server_id)?;
                    return Ok(AuthState::Registered);
                }
                // some networks only register nicks that have been in use for a while
                Reply::Wait(secs) if waited < 2 => {
                    waited += 1;
                    tracing::info!(
                        "NickServ wants the nick to age: registering again in {} s",
                        secs + 1
                    );
                    keep_alive(c, Duration::from_secs(secs + 1)).await?;
                }
                Reply::Wait(_) => bail!(
                    "server '{server_id}': REGISTER still refused after waiting (nick too new)"
                ),
                // an earlier run registered the nick but did not see the answer: our saved password
                // is the right one, so just log in
                Reply::Err(e) if e.to_lowercase().contains("already") => {
                    tracing::info!(
                        "nick already registered (earlier run), identifying with the saved password"
                    );
                    store.lock().unwrap().mark_registered(server_id)?;
                    break;
                }
                Reply::Err(e) => bail!("server '{server_id}': REGISTER failed: {e}"),
            }
        }
    }

    let id = identify_message(auth, &account, &password)?.context("identify message")?;
    c.send(&id).await?;
    match wait_reply(c, wait, &password).await? {
        Reply::Ok => Ok(AuthState::Identified),
        Reply::Err(e) => bail!("server '{server_id}': IDENTIFY failed: {e}"),
        Reply::Wait(_) => bail!("server '{server_id}': IDENTIFY refused: nick too new"),
    }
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
    fn syntax_complaints_are_errors_and_register_can_use_the_account() {
        let n = |t: &str| Message::parse(&format!(":NickServ!s@h NOTICE me :{t}")).unwrap();
        for t in [
            "Syntax: REGISTER <account> <password> <email>",
            "Insufficient parameters for REGISTER.",
            "Unknown command REGISTER. \"/msg NickServ HELP\" for help.",
        ] {
            assert!(matches!(classify(&n(t)), Some(Reply::Err(_))), "{t}");
        }
        // networks with account-first syntax (Atheme): {account} in register_command
        let a = Auth {
            method: "nickserv".into(),
            auto_register: true,
            register_command: Some(
                "PRIVMSG NickServ :REGISTER {account} {password} {email}".into(),
            ),
            email: Some("a@b.c".into()),
            ..Auth::default()
        };
        let m = register_message(&a, "mynick", "pw").unwrap().unwrap();
        assert_eq!(m.to_string(), "PRIVMSG NickServ :REGISTER mynick pw a@b.c");
        // raw alias command instead of PRIVMSG
        let a = Auth {
            register_command: Some("NICKSERV REGISTER {password} {email}".into()),
            ..a
        };
        assert_eq!(
            register_message(&a, "mynick", "pw")
                .unwrap()
                .unwrap()
                .to_string(),
            "NICKSERV REGISTER pw a@b.c"
        );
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
        assert!(
            register_message(&Auth::default(), "me", "x")
                .unwrap()
                .is_none()
        );
        // nickserv but auto_register off
        assert!(register_message(&nickserv(), "me", "x").unwrap().is_none());
    }

    #[test]
    fn register_uses_template_and_email() {
        let a = Auth {
            auto_register: true,
            register_command: Some("PRIVMSG NickServ :REGISTER {password} {email}".into()),
            email: Some("a@b.invalid".into()),
            ..nickserv()
        };
        let m = register_message(&a, "me", "pw").unwrap().unwrap();
        assert_eq!(m.params[1], "REGISTER pw a@b.invalid");
        // no address in the config: a made-up one per account; {account} / {nick} also work in it
        let a = Auth { email: None, ..a };
        let m = register_message(&a, "me", "pw").unwrap().unwrap();
        assert_eq!(m.params[1], "REGISTER pw me@example.invalid");
        let a = Auth {
            email: Some("hub+{nick}@x.invalid".into()),
            ..a
        };
        let m = register_message(&a, "xh4k9d2q", "pw").unwrap().unwrap();
        assert_eq!(m.params[1], "REGISTER pw hub+xh4k9d2q@x.invalid");
        // no register_command either: the common `REGISTER <password> <email>`
        let a = Auth {
            register_command: None,
            email: None,
            ..a
        };
        let m = register_message(&a, "me", "pw").unwrap().unwrap();
        assert_eq!(
            (m.params[0].as_str(), m.params[1].as_str()),
            ("NickServ", "REGISTER pw me@example.invalid")
        );
    }

    #[test]
    fn rejects_injection_and_empty() {
        let a = nickserv();
        assert!(identify_message(&a, "me", "pw\r\nQUIT :x").is_err());
        assert!(identify_message(&a, "me\n", "pw").is_err());
        assert!(identify_message(&a, "me", "").is_err());
    }

    #[test]
    fn classify_nickserv_replies() {
        let p = |l: &str| Message::parse(l).unwrap();
        // real transcript of a network that requires registered nicks (REGISTER <password> <email>)
        for ok in [
            ":NickServ!NickServ@s NOTICE me :Nickname me registered.",
            ":NickServ!NickServ@s NOTICE me :Nickname Me registered.",
        ] {
            assert_eq!(classify(&p(ok)), Some(Reply::Ok), "{ok}");
        }
        // the password line that follows is neither OK nor error (and must not be mistaken for one)
        assert_eq!(
            classify(&p(
                ":NickServ!NickServ@s NOTICE me :Your password is secret - remember this for later use."
            )),
            None
        );
        assert_eq!(
            classify(&p(
                ":NickServ!NickServ@s NOTICE me :This nickname is registered and protected."
            )),
            None
        );
        assert!(matches!(
            classify(&p(
                ":NickServ!NickServ@s NOTICE me :Nickname me is already registered."
            )),
            Some(Reply::Err(_))
        ));
        assert!(matches!(
            classify(&p(
                ":NickServ!NickServ@s NOTICE me :Nickname me is not registered."
            )),
            Some(Reply::Err(_))
        ));
        assert_eq!(
            classify(&p(":NickServ!NickServ@s NOTICE me :Account created")),
            Some(Reply::Ok)
        );
        assert_eq!(
            classify(&p(
                ":NickServ!NickServ@s NOTICE me :You're now logged in as me"
            )),
            Some(Reply::Ok)
        );
        assert!(matches!(
            classify(&p(":NickServ!NickServ@s NOTICE me :Account already exists")),
            Some(Reply::Err(_))
        ));
        assert!(matches!(
            classify(&p(
                ":NickServ!NickServ@s NOTICE me :Could not login with your username/password"
            )),
            Some(Reply::Err(_))
        ));
        // not from NickServ -> ignored (a user cannot spoof success)
        assert_eq!(classify(&p(":evil!u@h NOTICE me :Account created")), None);
        assert_eq!(
            classify(&p(":s 900 me me!u@h me :You are now logged in")),
            Some(Reply::Ok)
        );
    }

    fn spawn_ergo() -> std::process::Child {
        // created by testenv/setup.sh
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/testenv/.ergo/second");
        std::process::Command::new("./ergo")
            .args(["run", "--conf", "ircd.yaml"])
            .current_dir(dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("start ergo: run testenv/setup.sh first")
    }

    /// Own Ergo on :6668: auto_register -> persisted account -> IDENTIFY from a fresh store,
    /// and a wrong password is rejected. `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_register_identify_and_wrong_password() {
        let mut ergo = spawn_ergo();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let pid = std::process::id();
        let nick = format!("hubauth{pid}");
        let path = std::env::temp_dir().join(format!("xh-live-acc-{pid}.json"));
        std::fs::remove_file(&path).ok();
        let auth = Auth {
            method: "nickserv".into(),
            auto_register: true,
            register_command: Some("PRIVMSG NickServ :REGISTER {password} {email}".into()),
            email: Some("hub@example.invalid".into()),
            wait_for_identify_ms: Some(5000),
            ..Auth::default()
        };
        let addr = "127.0.0.1:6668";

        let store = Mutex::new(AccountStore::open(&path).unwrap());
        let mut c = Client::connect(addr, std::slice::from_ref(&nick))
            .await
            .unwrap();
        let r = authenticate(&mut c, "live", &auth, &store).await;
        assert_eq!(r.unwrap(), AuthState::Registered);
        drop(c);

        // fresh store from disk, other nick: must IDENTIFY with the saved account
        let store = Mutex::new(AccountStore::open(&path).unwrap());
        let mut c = Client::connect(addr, &[format!("{nick}b")]).await.unwrap();
        let r = authenticate(&mut c, "live", &auth, &store).await;
        assert_eq!(r.unwrap(), AuthState::Identified);
        drop(c);

        // corrupt the saved password -> IDENTIFY must fail with a clear error
        let txt = std::fs::read_to_string(&path).unwrap();
        let pw = store.lock().unwrap().get("live").unwrap().password.clone();
        std::fs::write(&path, txt.replace(&pw, "wrongwrongwrongwrong1234")).unwrap();
        let store = Mutex::new(AccountStore::open(&path).unwrap());
        let mut c = Client::connect(addr, &[format!("{nick}c")]).await.unwrap();
        let err = authenticate(&mut c, "live", &auth, &store)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("IDENTIFY failed"), "{err:#}");

        ergo.kill().unwrap();
        ergo.wait().unwrap();
        std::fs::remove_file(&path).ok();
    }

    /// Fake network: answers REGISTER/IDENTIFY with the given NickServ lines. Returns its address
    /// and a receiver of the commands it saw.
    async fn fake_net(
        on_register: &'static [&'static str],
        on_identify: &'static [&'static str],
    ) -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut lines = BufReader::new(r).lines();
            let mut nick = String::from("me");
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(n) = line.strip_prefix("NICK ") {
                    nick = n.to_string();
                } else if line.starts_with("USER ") {
                    w.write_all(format!(":srv 001 {nick} :welcome\r\n").as_bytes())
                        .await
                        .unwrap();
                } else if line.starts_with("PRIVMSG NickServ :") {
                    let _ = tx.send(line.clone());
                    let answers = if line.contains("REGISTER") {
                        on_register
                    } else {
                        on_identify
                    };
                    for a in answers {
                        let a = a.replace("{nick}", &nick);
                        w.write_all(
                            format!(":NickServ!NickServ@services NOTICE {nick} :{a}\r\n")
                                .as_bytes(),
                        )
                        .await
                        .unwrap();
                    }
                }
            }
        });
        (addr, rx)
    }

    fn register_auth() -> Auth {
        Auth {
            method: "nickserv".into(),
            auto_register: true,
            register_command: Some("PRIVMSG NickServ :REGISTER {password} {email}".into()),
            email: Some("hub@example.invalid".into()),
            wait_for_identify_ms: Some(2000),
            ..Auth::default()
        }
    }

    fn temp_store(tag: &str) -> Mutex<AccountStore> {
        let p = std::env::temp_dir().join(format!("xh-auth-{tag}-{}.json", std::process::id()));
        std::fs::remove_file(&p).ok();
        Mutex::new(AccountStore::open(&p).unwrap())
    }

    #[tokio::test]
    async fn nickserv_age_requirement_is_waited_out_then_registration_succeeds() {
        // first REGISTER: "must have been using this nick for at least 1 second", second one works
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut lines = BufReader::new(r).lines();
            let mut tries = 0;
            while let Ok(Some(line)) = lines.next_line().await {
                if line.starts_with("USER ") {
                    w.write_all(b":srv 001 hubnick :welcome\r\n").await.unwrap();
                } else if line.contains("REGISTER") {
                    tries += 1;
                    let a = if tries == 1 {
                        "You must have been using this Nick for at least 1 seconds to register."
                    } else {
                        "Nickname hubnick registered."
                    };
                    w.write_all(
                        format!(":NickServ!NickServ@services NOTICE hubnick :{a}\r\n").as_bytes(),
                    )
                    .await
                    .unwrap();
                }
            }
        });
        let store = temp_store("age");
        let mut c = Client::connect(&addr, &["hubnick".to_string()])
            .await
            .unwrap();
        let t = std::time::Instant::now();
        let r = authenticate(&mut c, "net", &register_auth(), &store)
            .await
            .unwrap();
        assert_eq!(r, AuthState::Registered);
        assert!(
            t.elapsed() >= Duration::from_secs(2),
            "waited N+1 seconds: {:?}",
            t.elapsed()
        );
    }

    #[test]
    fn age_requirement_is_parsed() {
        let n =
            |t: &str| classify(&Message::parse(&format!(":NickServ!s@h NOTICE me :{t}")).unwrap());
        assert_eq!(
            n("You must have been using this Nick for at least 30 seconds to register."),
            Some(Reply::Wait(30))
        );
        assert_eq!(n("You must wait at least 5 seconds"), Some(Reply::Wait(5)));
        assert_eq!(
            n("at least some seconds"),
            Some(Reply::Wait(30)),
            "no number: assume 30"
        );
    }

    #[tokio::test]
    async fn a_register_hint_from_nickserv_is_not_a_failure() {
        // real transcript of SceneP2P: this notice arrives right after the welcome
        const HINT: &str = "Your nickname is not registered. To register it, use: /msg NickServ REGISTER password email";
        let hint = HINT;
        let n = |t: &str| {
            classify(&Message::parse(&format!(":NickServ!services@S NOTICE me :{t}")).unwrap())
        };
        assert_eq!(n(hint), None);
        // ... but the same words with a real refusal still fail
        assert!(matches!(
            n("Nick me isn't registered."),
            Some(Reply::Err(_))
        ));
        // the hint first, then the real answer: registration succeeds
        let (addr, _seen) = fake_net(&[HINT, "Nickname {nick} registered."], &[]).await;
        let store = temp_store("hint");
        let mut c = Client::connect(&addr, &["hubnick".to_string()])
            .await
            .unwrap();
        let r = authenticate(&mut c, "net", &register_auth(), &store)
            .await
            .unwrap();
        assert_eq!(r, AuthState::Registered);
    }

    #[tokio::test]
    async fn registration_with_the_answer_of_a_real_network_succeeds() {
        // answers copied from a network that requires registered nicks
        let (addr, mut seen) = fake_net(
            &[
                "Nickname {nick} registered.",
                "Your password is SECRET - remember this for later use.",
            ],
            &[],
        )
        .await;
        let store = temp_store("reg");
        let mut c = Client::connect(&addr, &["hubnick".to_string()])
            .await
            .unwrap();
        let r = authenticate(&mut c, "net", &register_auth(), &store)
            .await
            .unwrap();
        assert_eq!(r, AuthState::Registered);
        assert!(seen.recv().await.unwrap().contains("REGISTER"));
        assert!(store.lock().unwrap().get("net").unwrap().registered);
    }

    #[tokio::test]
    async fn anope_style_identify_without_account_works_and_the_account_form_is_an_error() {
        // Anope on some networks answers "IDENTIFY <account> <password>" with "Nick x isn't registered."
        // but accepts "IDENTIFY <password>". The wrong form must not count as success.
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let serve = || async {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = l.local_addr().unwrap().to_string();
            tokio::spawn(async move {
                let (s, _) = l.accept().await.unwrap();
                let (r, mut w) = s.into_split();
                let mut lines = BufReader::new(r).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if line.starts_with("USER ") {
                        w.write_all(b":srv 001 hubnick :welcome\r\n:NickServ!NickServ@services NOTICE hubnick :This nickname is registered and protected.  If it is your\r\n").await.unwrap();
                    } else if let Some(rest) = line.strip_prefix("PRIVMSG NickServ :IDENTIFY ") {
                        let reply = if rest.split(' ').count() == 1 {
                            "Password accepted - you are now recognized."
                        } else {
                            "Nick hubnick isn't registered."
                        };
                        w.write_all(
                            format!(":NickServ!NickServ@services NOTICE hubnick :{reply}\r\n")
                                .as_bytes(),
                        )
                        .await
                        .unwrap();
                    }
                }
            });
            addr
        };
        let store = temp_store("anope");
        store.lock().unwrap().create("net", "hubnick").unwrap();
        store.lock().unwrap().mark_registered("net").unwrap();
        // default template (account + password): refused, with the server's words
        let mut c = Client::connect(&serve().await, &["hubnick".to_string()])
            .await
            .unwrap();
        let err = authenticate(&mut c, "net", &register_auth(), &store)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("isn't registered"), "{err:#}");
        // configured without the account: identified
        let auth = Auth {
            identify_command: Some("PRIVMSG NickServ :IDENTIFY {password}".into()),
            ..register_auth()
        };
        let mut c = Client::connect(&serve().await, &["hubnick".to_string()])
            .await
            .unwrap();
        assert_eq!(
            authenticate(&mut c, "net", &auth, &store).await.unwrap(),
            AuthState::Identified
        );
    }

    #[tokio::test]
    async fn a_nick_registered_by_an_earlier_run_is_identified_instead() {
        let (addr, mut seen) = fake_net(
            &["Nickname {nick} is already registered."],
            &["You are now identified for {nick}."],
        )
        .await;
        let store = temp_store("again");
        let mut c = Client::connect(&addr, &["hubnick".to_string()])
            .await
            .unwrap();
        let r = authenticate(&mut c, "net", &register_auth(), &store)
            .await
            .unwrap();
        assert_eq!(r, AuthState::Identified);
        assert!(seen.recv().await.unwrap().contains("REGISTER"));
        assert!(seen.recv().await.unwrap().contains("IDENTIFY"));
        assert!(
            store.lock().unwrap().get("net").unwrap().registered,
            "remembered for the next start"
        );
    }
}
