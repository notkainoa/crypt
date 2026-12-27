//! SMTP always authenticates after verified TLS; no opportunistic downgrade.
use crate::{Error, Result};
use lettre::{
    AsyncSmtpTransport, Tokio1Executor,
    address::Envelope,
    transport::smtp::{
        authentication::{Credentials, Mechanism},
        client::{AsyncSmtpConnection, Certificate, CertificateStore, Tls, TlsParameters},
        commands::{Data, Ehlo, Mail, Rcpt},
        extension::{ClientId, Extension, MailBodyParameter, MailParameter},
        response::{Response, Severity},
    },
};
use std::{path::Path, time::Duration};
pub struct Smtp(AsyncSmtpTransport<Tokio1Executor>, Probe);
struct Probe {
    /// Where to connect: the host, or an address of it already checked.
    server: String,
    port: u16,
    starttls: bool,
    tls: TlsParameters,
    credentials: Credentials,
    mechanisms: Vec<Mechanism>,
}
impl Smtp {
    #[allow(clippy::too_many_arguments, reason = "the server, the sign-in and how it is checked, as given")]
    pub fn new(
        host: &str,
        port: u16,
        starttls: bool,
        user: &str,
        pw: &str,
        ca: Option<&Path>,
        fixture: bool,
        xoauth2: bool,
        at: Option<std::net::IpAddr>,
    ) -> Result<Self> {
        if port == 0
            || host.is_empty()
            || host.chars().any(|c| c.is_control() || c.is_whitespace())
            || fixture && !crate::loopback(host)
            || !fixture && ca.is_some()
        {
            return Err(Error::Unsupported);
        }
        let mut params = TlsParameters::builder(host.to_owned());
        let at_addrs: Vec<std::net::SocketAddr> = at
            .into_iter()
            .map(|ip| std::net::SocketAddr::new(ip, port))
            .collect();
        if let Some(ca) = ca {
            let bytes = std::fs::read(ca).map_err(|_| Error::Tls)?;
            params = params
                .certificate_store(CertificateStore::None)
                .add_root_certificate(Certificate::from_pem(&bytes).map_err(|_| Error::Tls)?);
        } else if crate::allow_loopback_self_signed(host, &at_addrs, fixture) {
            params = params
                .dangerous_accept_invalid_certs(true)
                .dangerous_accept_invalid_hostnames(true);
        }
        let tls = params.build_rustls().map_err(|_| Error::Tls)?;
        // The certificate is checked against the host either way.
        let server = at.map_or_else(|| host.to_owned(), |ip| ip.to_string());
        let credentials = Credentials::new(user.into(), pw.into());
        // Round 12: an OAuth account (Microsoft) authenticates with its access token.
        let mechanisms = if xoauth2 { vec![Mechanism::Xoauth2] } else { vec![Mechanism::Plain, Mechanism::Login] };
        let probe = Probe { server: server.clone(), port, starttls, tls: tls.clone(), credentials: credentials.clone(), mechanisms: mechanisms.clone() };
        Ok(Self(
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(server)
                .port(port)
                .tls(if starttls {
                    Tls::Required(tls)
                } else {
                    Tls::Wrapper(tls)
                })
                .credentials(credentials)
                .authentication(mechanisms)
                .allow_partial_recipients(false)
                .timeout(Some(Duration::from_secs(20)))
                .build(),
            probe,
        ))
    }
    /// The largest message the server takes (its EHLO SIZE), None when it names none. lettre
    /// doesn't keep SIZE, so this asks EHLO once more on a connection of its own (after
    /// STARTTLS where that is the setting, as the server may advertise differently before).
    pub async fn size_limit(&self) -> Result<Option<u64>> {
        let p = &self.1;
        let hello = ClientId::default();
        let mut c = AsyncSmtpConnection::connect_tokio1(
            (p.server.as_str(), p.port),
            Some(Duration::from_secs(20)),
            &hello,
            (!p.starttls).then(|| p.tls.clone()),
            None,
        )
        .await
        .map_err(classify)?;
        if p.starttls {
            c.starttls(p.tls.clone(), &hello).await.map_err(classify)?;
        }
        let r = c.command(Ehlo::new(hello)).await.map_err(classify)?;
        let _ended = c.quit().await; // the message is accepted or refused already
        Ok(r.message().find_map(|l| {
            let mut w = l.split_whitespace();
            w.next().filter(|k| k.eq_ignore_ascii_case("SIZE"))?;
            w.next()?.parse::<u64>().ok().filter(|v| *v > 0)
        }))
    }
    /// Round 13 (provider facts): sign in once on a connection of its own and say the server's
    /// reply as it said it (code and text): for a deliberately wrong password or token, the exact
    /// refusal. Nothing is sent; never retried.
    pub async fn auth_reply(&self, user: &str, secret: &str, xoauth2: bool) -> Result<String> {
        use std::error::Error as _;
        let p = &self.1;
        let hello = ClientId::default();
        let mut c = AsyncSmtpConnection::connect_tokio1(
            (p.server.as_str(), p.port),
            Some(Duration::from_secs(20)),
            &hello,
            (!p.starttls).then(|| p.tls.clone()),
            None,
        )
        .await
        .map_err(classify)?;
        if p.starttls {
            c.starttls(p.tls.clone(), &hello).await.map_err(classify)?;
        }
        let mechanisms = if xoauth2 { vec![Mechanism::Xoauth2] } else { vec![Mechanism::Plain, Mechanism::Login] };
        let r = c.auth(&mechanisms, &Credentials::new(user.into(), secret.into())).await;
        let _ended = c.quit().await; // one attempt only
        Ok(match r {
            Ok(r) => format!("{} {} (the sign-in was taken)", r.code(), r.message().collect::<Vec<_>>().join(" ")),
            Err(e) => match e.status() {
                Some(code) => format!("{code} {}", e.source().map(|s| s.to_string()).unwrap_or_default()),
                None => format!("no reply code ({e})"),
            },
        })
    }
    pub async fn test(&self) -> Result<()> {
        if self.0.test_connection().await.map_err(classify)? {
            Ok(())
        } else {
            Err(Error::Offline)
        }
    }
    /// As `test`, a sign-in the server turned down told apart from a server that refused.
    pub async fn test_sign_in(&self) -> Result<()> {
        match self.0.test_connection().await {
            Ok(true) => Ok(()),
            Ok(false) => Err(Error::Offline),
            Err(e) if e.status().is_some_and(|c| matches!(c.to_string().as_str(), "530" | "534" | "535" | "538")) => Err(Error::Authorization),
            Err(e) => Err(classify(e)),
        }
    }
    /// `leaves` is asked once the server is ready for the message, right before any of it goes: with
    /// a no, nothing does (NotSent).
    pub async fn submit(&self, from: &str, to: &[String], raw: &[u8], leaves: &(dyn Fn() -> bool + Sync)) -> Result<()> {
        let env = Envelope::new(
            Some(from.parse().map_err(|_| Error::Protocol)?),
            to.iter()
                .map(|v| v.parse().map_err(|_| Error::Protocol))
                .collect::<Result<_>>()?,
        )
        .map_err(|_| Error::Protocol)?;
        let delivery = inbox_mail::smtp_bytes(raw).ok_or(Error::Protocol)?;
        // Step by step, so that a connection that goes before the message is handed over is known
        // to have sent nothing: only what fails after that leaves the person wondering.
        let (mut c, ready) = match self.offer(&env, &delivery).await {
            Ok(pair) => pair,
            Err(e) => {
                return Err(match submission_error(e) {
                    Error::Uncertain | Error::Offline => Error::NotSent,
                    e => e,
                });
            }
        };
        if !data_ready(&ready) {
            return Err(Error::Protocol);
        }
        // (The connection is dropped in the middle of its DATA: a server keeps nothing of that.)
        if !leaves() {
            return Err(Error::NotSent);
        }
        let taken = c.message(&delivery).await;
        let _ended = c.quit().await; // the message is accepted or refused already
        match taken {
            Ok(resp) if message_accepted(&resp) => Ok(()),
            Ok(_) => Err(Error::Uncertain),
            Err(e) => Err(submission_error(e)),
        }
    }
    /// A signed-in connection whose server has answered DATA.
    async fn offer(&self, env: &Envelope, message: &[u8]) -> std::result::Result<(AsyncSmtpConnection, Response), lettre::transport::smtp::Error> {
        let p = &self.1;
        let hello = ClientId::default();
        let mut c = AsyncSmtpConnection::connect_tokio1((p.server.as_str(), p.port), Some(Duration::from_secs(20)), &hello, (!p.starttls).then(|| p.tls.clone()), None).await?;
        if p.starttls {
            c.starttls(p.tls.clone(), &hello).await?;
        }
        c.auth(&p.mechanisms, &p.credentials).await?;
        // As lettre's own send does: said where the server knows the word; a server that doesn't
        // gets the message as it is, and answers for itself.
        let mut options = vec![];
        if env.from().into_iter().chain(env.to()).any(|a| !AsRef::<str>::as_ref(a).is_ascii()) {
            options.push(MailParameter::SmtpUtfEight);
        }
        if !message.is_ascii() && c.server_info().supports_feature(Extension::EightBitMime) {
            options.push(MailParameter::Body(MailBodyParameter::EightBitMime));
        }
        c.command(Mail::new(env.from().cloned(), options)).await?;
        for to in env.to() {
            c.command(Rcpt::new(to.clone(), vec![])).await?;
        }
        let ready = c.command(Data).await?;
        Ok((c, ready))
    }
}

/// RFC 5321: DATA requires a 3xx intermediate reply before sending message bytes.
fn data_ready(resp: &Response) -> bool {
    resp.code().severity == Severity::PositiveIntermediate
}

/// RFC 5321: the final reply after the message terminator requires a 2xx completion reply.
fn message_accepted(resp: &Response) -> bool {
    resp.code().severity == Severity::PositiveCompletion
}
fn classify(e: lettre::transport::smtp::Error) -> Error {
    if std::env::var_os("INBOX_LOG").is_some() {
        eprintln!("source-imap: SMTP error without a status: transient={} permanent={} client={}", e.is_transient(), e.is_permanent(), e.is_client());
    }
    // Lettre wraps a rustls handshake failure in a connection io::Error. A bad
    // certificate is not an unreachable SMTP server (including after STARTTLS).
    use std::error::Error as _;
    let mut source = e.source();
    while let Some(err) = source {
        let cause = err.downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref)
            .and_then(|tls| tls.downcast_ref::<rustls::Error>());
        if matches!(cause, Some(rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented)) {
            return Error::Tls;
        }
        source = err.source();
    }
    if e.is_tls() {
        Error::Tls
    } else if e.to_string().starts_with("Connection error") {
        // Refused, not found, no route: the session never began, nothing was sent.
        Error::NotSent
    } else if e.is_permanent() || e.is_transient() || e.is_client() {
        Error::Refused
    } else {
        Error::Uncertain
    }
}

/// Whether a refusal is about the address the mail is from, not about who it goes to.
fn sender_refused(code: u16, enhanced: &str, lower: &str) -> bool {
    enhanced.starts_with("5.1.7")
        || enhanced.starts_with("5.1.8")
        || lower.contains("sender") && matches!(code, 550 | 553)
        // iCloud, of an address that isn't set up there: "5.7.0 From address is not one of your addresses".
        || lower.contains("from address") && matches!(code, 550 | 553 | 554)
}
fn submission_error(e: lettre::transport::smtp::Error) -> Error {
    use inbox_source::SendFailure as F;
    use std::error::Error as _;
    let Some(code) = e.status().and_then(|c| c.to_string().parse::<u16>().ok()) else {
        return classify(e);
    };
    let text = e.source().map(|s| s.to_string()).unwrap_or_default();
    let enhanced = text.split_whitespace().next().unwrap_or("");
    let lower = text.to_ascii_lowercase();
    if std::env::var_os("INBOX_LOG").is_some() {
        eprintln!("source-imap: SMTP refused the submission: {code} {enhanced}");
    }
    // Round 12: Exchange Online with SMTP AUTH turned off for the tenant or the mailbox (5.7.139):
    // signing in again won't help; an administrator has to allow it.
    // A full mailbox, the recipient's or the sender's: neither the message's size nor an address
    // that is wrong. The server's words tell which, when they do.
    let full = matches!(enhanced, "5.2.2") || lower.contains("quota") || lower.contains("mailbox full") || lower.contains("mailbox is full") || lower.contains("out of storage");
    let f = if code >= 500 && full {
        F::server(Some(code), &text)
    } else if code == 535 && (enhanced == "5.7.139" || lower.contains("smtpclientauthentication is disabled")) {
        F::SubmissionDisabled
    } else if matches!(code, 530 | 534 | 535 | 538) {
        F::SignInNeeded
    } else if code == 552 || matches!(enhanced, "5.2.3" | "5.3.4") {
        F::MessageTooLarge
    } else if sender_refused(code, enhanced, &lower) {
        F::SenderNotAllowed
    } else if enhanced.starts_with("5.1.")
        || matches!(code, 551 | 553)
        || code == 550
            && (lower.contains("recipient")
                || lower.contains("mailbox")
                || lower.contains("user unknown"))
    {
        F::RecipientRefused
    } else if matches!(enhanced, "4.7.0" | "4.7.1") || lower.contains("rate limit") {
        F::RateLimited { retry_after: None }
    } else if (400..500).contains(&code) {
        // 4xx: "not now" (busy, greylisted, out of resources): the message wasn't taken and
        // goes again later by itself.
        return Error::Refused;
    } else {
        F::server(Some(code), &text)
    };
    Error::SendRejected(f)
}

#[cfg(test)]
mod tests {
    use super::{data_ready, message_accepted, sender_refused};
    use lettre::transport::smtp::response::{Category, Code, Detail, Response, Severity};

    #[test]
    fn a_refused_from_is_told_from_a_refused_recipient() {
        let said = |code: u16, text: &str| sender_refused(code, text.split_whitespace().next().unwrap_or(""), &text.to_ascii_lowercase());
        // iCloud's words, once the message itself is there.
        assert!(said(550, "5.7.0 From address is not one of your addresses"));
        assert!(said(553, "5.7.1 Sender address rejected: not owned by user"));
        assert!(!said(550, "5.1.1 No such user here"));
        assert!(!said(450, "4.7.1 From address is being looked at"));
    }

    #[test]
    fn smtp_reply_classes_are_checked_for_data_and_message() {
        let ok_250 = Response::new(Code::new(Severity::PositiveCompletion, Category::MailSystem, Detail::Zero), vec!["OK".into()]);
        let data_354 = Response::new(Code::new(Severity::PositiveIntermediate, Category::MailSystem, Detail::Four), vec!["Start mail input".into()]);
        assert!(data_ready(&data_354));
        assert!(!data_ready(&ok_250), "2xx after DATA is not ready for body");
        assert!(message_accepted(&ok_250));
        assert!(!message_accepted(&data_354), "3xx after body is not accepted");
    }
}
