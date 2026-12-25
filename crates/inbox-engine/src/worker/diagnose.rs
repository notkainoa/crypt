//! Why a mail server someone is adding couldn't be reached, told apart so that they can act on
//! it: this computer has no network, there is no such server, nothing takes mail on that port, it
//! took the connection and said nothing, or what is wrong with its certificate. Only where a
//! person waits for the answer (adding an account, a new password); an account that syncs keeps
//! `Offline` and `Certificate`, and tries again by itself.
use super::*;
use std::net::{Ipv4Addr, Ipv6Addr, UdpSocket};

/// Whether this computer has a way out at all. Nothing is sent: connecting a UDP socket only asks
/// the system for a route.
fn has_route() -> bool {
    let v4 = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|s| s.connect((Ipv4Addr::new(192, 0, 2, 1), 9)));
    v4.is_ok() || UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).and_then(|s| s.connect((Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), 9))).is_ok()
}
fn said(reason: &'static str) -> Fault {
    Fault::Provider(s::ProviderFailure::local(s::FailureKind::Unavailable, reason))
}
/// `f` from connecting to a server, as what the person can do something about.
pub(super) async fn explained(f: Fault, host: &str, port: u16) -> Fault {
    match f {
        Fault::Certificate => source_imap::tls_problem(host, port).map_or(f, |reason| Fault::Provider(s::ProviderFailure::local(s::FailureKind::Refused, reason))),
        Fault::Offline => {
            let here = source_imap::loopback(host);
            if !here && !has_route() {
                return f;
            }
            let look = tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, port))).await;
            let found: Vec<_> = match look {
                Ok(Ok(found)) => found.collect(),
                Ok(Err(_)) | Err(_) => return said("serverNotFound"),
            };
            if found.is_empty() {
                return said("serverNotFound");
            }
            match tokio::time::timeout(Duration::from_secs(2), tokio::net::TcpStream::connect(found.as_slice())).await {
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => said("portClosed"),
                // It answers now, or it stays silent: it is there, and it didn't serve the sign-in.
                _ => said("noAnswer"),
            }
        }
        other => other,
    }
}
