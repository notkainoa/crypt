//! Which addresses an account's mail is from and to, without its mail: the address lines alone of the
//! newest in Sent, then in the inbox and the archive. A few hundred of them are two or three short answers, also from
//! a mailbox whose first download takes an hour.
use super::*;
use mail_parser::MessageParser;

const SENT: u32 = 200;
const INBOX: u32 = 300;
/// Where the mail is of someone who keeps their inbox empty.
const ARCHIVE: u32 = 300;
/// Of one message: these lines at most, and so many people (as `delivery_order`).
const LINES: usize = 64 * 1024;
const PEOPLE: usize = 100;
/// In one answer, so that a slow server gives something soon.
const PAGE: u32 = 100;

impl Imap {
    /// Hands over each page as it comes, the newest first: what a connection that goes had given stays.
    pub async fn address_heads(&self, got: &(dyn Fn(Vec<s::AddressHead>) + Send + Sync)) -> Result<()> {
        for (role, most) in [(s::Role::Sent, SENT), (s::Role::Inbox, INBOX), (s::Role::Archive, ARCHIVE)] {
            let Some(folder) = self.folders.values().find(|f| f.role == role) else { continue };
            let mut state = self.state.lock().await;
            let exists = match state.wire.examine(&folder.name).await {
                Ok((_, exists)) => exists,
                Err(Error::Refused) => continue,
                Err(e) => return Err(e),
            };
            let (mut high, last) = (exists, exists.saturating_sub(most));
            while high > last {
                let low = high.saturating_sub(PAGE).max(last) + 1;
                let ask = format!("FETCH {low}:{high} (UID BODY.PEEK[HEADER.FIELDS (FROM TO CC DELIVERED-TO X-ORIGINAL-TO LIST-ID)])");
                match state.wire.query(&ask).await {
                    Ok(reply) => got(reply.data.iter().filter_map(|d| head(d, role == s::Role::Sent)).collect()),
                    // Lines this server can't give, or not in a way that can be read: the next may be.
                    Err(Error::Refused) => break,
                    Err(e) => return Err(e),
                }
                high = low - 1;
            }
        }
        Ok(())
    }
}
fn head(d: &Data<'_>, sent: bool) -> Option<s::AddressHead> {
    let Data::Fetch { items, .. } = d else { return None };
    let raw = items.as_ref().iter().find_map(|i| match i {
        Item::BodyExt { section: Some(Section::HeaderFields(None, _)), data, .. } => data.0.as_ref(),
        _ => None,
    })?;
    read(raw.as_ref(), sent)
}
fn read(raw: &[u8], sent: bool) -> Option<s::AddressHead> {
    let raw = &raw[..raw.len().min(LINES)];
    let m = MessageParser::new().parse_headers(raw)?;
    let from = mime::actors(m.from()).into_iter().next()?;
    let address = from.endpoint?.trim().to_lowercase();
    let fields = s::header_fields(raw);
    let bare = |list| mime::actors(list).into_iter().filter_map(|a| a.endpoint).map(|a| a.trim().to_lowercase()).filter(|a| a.len() <= 254).take(PEOPLE).collect::<Vec<_>>();
    let mut to = bare(m.to());
    to.extend(bare(m.cc()));
    to.truncate(PEOPLE);
    Some(s::AddressHead {
        sent,
        name: if from.name.trim().eq_ignore_ascii_case(&address) { String::new() } else { s::tidy_name(&from.name) },
        from: address,
        to,
        delivered_to: s::delivery_order(&fields).addresses,
        list: fields.iter().any(|(n, _)| n.eq_ignore_ascii_case("List-Id")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_lines_alone_say_who_a_mail_is_from_and_to() {
        let raw = b"From: Jordan Reed <Jordan@Fieldnote.example>\r\nTo: Ana <ana@work.example>,\r\n eli@work.example\r\nCc: dov@work.example\r\nDelivered-To: jordan@icloud.example\r\n\r\n";
        let h = read(raw, true).expect("read");
        assert_eq!((h.from.as_str(), h.name.as_str(), h.sent, h.list), ("jordan@fieldnote.example", "Jordan Reed", true, false));
        assert_eq!(h.to, ["ana@work.example", "eli@work.example", "dov@work.example"]);
        assert_eq!(h.delivered_to, ["jordan@icloud.example"]);
        assert!(read(b"From: x@list.example\r\nList-Id: <talk.list.example>\r\n\r\n", false).expect("read").list);
        assert!(read(b"To: ana@work.example\r\n\r\n", false).is_none(), "from nobody");
    }

    /// Lines somebody made to be a nuisance: no more is kept of them than of anybody's.
    #[test]
    fn long_and_odd_lines_are_kept_short() {
        // "Bea<tab>Moss<newline>x", as an encoded word.
        let odd = read(b"From: =?utf-8?B?QmVhCU1vc3MKeA==?= <bea@fieldnote.example>\r\nTo: ana@work.example\r\n\r\n", true).expect("read");
        assert_eq!(odd.name, "Bea Moss x");
        let crowd: Vec<String> = (0..3_000).map(|n| format!("p{n}@work.example")).collect();
        let raw = format!("From: \"{}\" <bea@fieldnote.example>\r\nTo: {}\r\nCc: {}\r\n\r\n", "n".repeat(9_000), crowd.join(",\r\n "), crowd.join(",\r\n "));
        let long = read(raw.as_bytes(), true).expect("read");
        assert_eq!((long.name.len(), long.to.len(), long.from.as_str()), (200, PEOPLE, "bea@fieldnote.example"));
    }
}
