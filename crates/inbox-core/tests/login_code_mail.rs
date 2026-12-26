//! The login code rules over a JSON list of synthetic test emails (`LOGIN_CODE_MAIL`), where the
//! right answer of each is known. Not run by itself:
//! `LOGIN_CODE_MAIL=... cargo test -p inbox-core --test login_code_mail -- --ignored --nocapture`

use inbox_core::login_code::{Input, popup_code};

#[derive(serde::Deserialize)]
struct Mail {
    id: String,
    is_positive: bool,
    expected_code: Option<String>,
    sender_name: Option<String>,
    from_addr: Option<String>,
    authenticated_domain: Option<String>,
    #[serde(default)]
    impostor: bool,
    subject: String,
    text: Option<String>,
    html: Option<String>,
}

#[test]
#[ignore = "needs LOGIN_CODE_MAIL"]
fn never_a_wrong_code() {
    let path = std::env::var("LOGIN_CODE_MAIL").expect("LOGIN_CODE_MAIL names the file");
    let mail: Vec<Mail> = serde_json::from_slice(&std::fs::read(path).expect("the file")).expect("its mail");
    let same = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase();
    let (mut right, mut wrong, mut missed) = (0, vec![], vec![]);
    let positive = mail.iter().filter(|m| m.is_positive).count();
    for m in &mail {
        let found = popup_code(&Input {
            subject: &m.subject,
            text: m.text.as_deref().unwrap_or_default(),
            html: m.html.as_deref(),
            impostor: m.impostor,
            from_name: m.sender_name.as_deref(),
            from_addr: m.from_addr.as_deref(),
            authenticated_domain: m.authenticated_domain.as_deref(),
        });
        match (found, m.expected_code.as_deref().filter(|_| m.is_positive)) {
            (Some(f), Some(e)) if same(&f) == same(e) => right += 1,
            (Some(f), e) => wrong.push(format!("{} said {} for {e:?}", m.id, f)),
            (None, Some(_)) => missed.push(m.id.as_str()),
            (None, None) => {}
        }
    }
    println!("{} emails, {positive} with a code: {right} right, {} wrong {wrong:?}, {} missed {missed:?}", mail.len(), wrong.len(), missed.len());
    assert!(wrong.is_empty());
}

/// Emails put together at random from code phrases, numbers and pieces of many scripts, in text and
/// in HTML, and the traps below with odd signs put in anywhere: none may break the reading.
/// LOGIN_CODE_RUNS asks for more of them.
#[test]
fn no_email_in_any_script_breaks_the_reading() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    const PIECES: &[&str] = &[
        "code", "Your code", "your code:", "Here’s your code", "verification code", "sign-in code", "passcode", "code is", "OTP", "Bestätigungscode", "code de vérification", "código", "认证", "验证码", "認証コード", "確認番号", "コード",
        "인증번호", "код подтверждения", "doğrulama kodu", "רמז", "קוד אימות", "رمز التحقق", "सत्यापन कोड", "รหัสยืนยัน", "κωδικός", "ΚΩΔΙΚΌΣ", "enter it on ", "sur l’", "gerät", "Kundennummer", "customer number", "is your", "is", "for Harbor", "Ref", "$", "€", "% off",
        "482913", "2048", "482 913", "48 29 13", "5 9 3 0 1 7", "G-482913", "K7Q2MX", "719-402", "W3K9-QT2F", "WDJB-MJHT", "٤٨٢٩١٣", "４８２９１３", "555-0199", "https://harbor.example/a?b=482913", "www.", "***-4821", "••••",
        ":", "：", ".", "。", ",", "-", "–", "—", "(", ")", "[", "】", "#", "&", "&amp;", "&#8217;", "&#x1F510;", "&", ";", "<", ">", "<p>", "</p>", "<b>", "<td>", "</td>", "<br>", "<!--", "-->", "<div style='display:none'>", "</div>", "<style>",
        " ", " ", " ", "\n", "\n\n", "\r\n", "\t", "\u{3000}", "\u{a0}", "\u{2009}", "\u{200b}", "\u{202e}", "\u{feff}", "\u{301}", "’", "•", "🔐", "👩‍💻", "İ", "ı", "ß", "ẞ", "Σ", "é", "ﬁ", "𝟜", "\0", "> ", "On Monday Sam wrote:",
    ];
    /// Whole sentences, or hardly any email gets as far as reading a number.
    const WHOLE: &[&str] = &["Your verification code is 482913.", "Login code:\n\n719-402", "Your code：　5 9 3 0 1 7", "Ihr Bestätigungscode lautet: 482913", "482913 is your Harbor login code.", "Enter the code below to sign in:\nK7Q2MX"];
    /// Spaces of two and three bytes, marks that belong to the letter before, emoji of several parts, signs
    /// that turn the direction, letters that change their length in small letters, and words that begin or
    /// end with a long letter where the rules look at a word's start or end.
    const ODD: &[&str] = &[
        "\u{a0}", "\u{3000}", "\u{2003}", "\u{2009}", "\u{202f}", "\u{2028}", "\u{2029}", "\u{85}", "\u{1680}", "\u{ad}", "\u{200b}", "\u{2060}", "\u{feff}", "\u{301}", "\u{308}", "\u{327}", "\u{20e3}", "\u{fe0f}",
        "\u{200d}", "👍🏽", "👩‍👩‍👧", "🇩🇪", "4️⃣", "🔐", "\u{200e}", "\u{200f}", "\u{202a}", "\u{202b}", "\u{202c}", "\u{202e}", "\u{2066}", "\u{2067}", "\u{2069}", "\u{61c}", "רמז", "رمز", "İ", "ẞ", "ß", "ﬁ", "ŉ", "ǰ", "Ω", "K", "Å", "Σ",
        " Änderungen ", " öffnen ", " überweisen ", " Übersetzungen, ", " élargir ", " être ", " ändern. ", " únete ", " über-ändern ", " zu ", " zuzugehen ", "’", "“", "：", "。", "！", "？", "…", "–", "\n", "\n\n", "\r\n", "\t", "\0", ". ", ", ", ": ", "-", "'", "&", "<", ">", "&uuml;", "&#0;",
    ];
    const SUBJECTS: &[&str] = &["Your Harbor login code", "認証コードのお知らせ", "Ihr Bestätigungscode", "Verify your email", "482913 is your code", ""];
    static BROKE: AtomicUsize = AtomicUsize::new(0);
    let runs: u64 = std::env::var("LOGIN_CODE_RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(20_000);
    let seed: u64 = std::env::var("LOGIN_CODE_SEED").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
    // `popup_code` catches a panic, so they are counted where they start.
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(|info| {
        if BROKE.fetch_add(1, Ordering::Relaxed) < 5 {
            eprintln!("{info}");
        }
    }));
    let mut state = 0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(seed);
    let mut next = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    let mut found = 0;
    for n in 0..runs {
        if n % 2 == 0 {
            let t = &TONGUES[next(TONGUES.len())];
            let purposes = [t.others, t.unlisted, t.signs_in][next(3)];
            let form = t.forms[next(t.forms.len())].replace('@', "").replace("{p}", purposes[next(purposes.len())]).replace("{P}", purposes[next(purposes.len())]);
            let mut mail = [t.names_it.to_owned(), form, "Harbor".to_owned()];
            for _ in 0..=next(4) {
                let s = &mut mail[[1, 1, 1, 1, 0, 2][next(6)]];
                let places: Vec<(usize, char)> = s.char_indices().collect();
                let odd = ODD[next(ODD.len())];
                match (next(3), places.iter().filter(|(_, c)| *c == ' ').count()) {
                    // In the place of a space, the way a mail program or a language writes it.
                    (1, spaces @ 1..) => {
                        let at = places.iter().filter(|(_, c)| *c == ' ').nth(next(spaces)).expect("counted").0;
                        s.replace_range(at..=at, odd);
                    }
                    // Cut there.
                    (2, _) if next(4) == 0 => s.truncate(places.get(next(places.len().max(1))).map_or(0, |p| p.0)),
                    _ => s.insert_str(places.get(next(places.len() + 1)).map_or(s.len(), |p| p.0), odd),
                }
            }
            let html = (next(2) == 0).then(|| format!("<p>{}</p>", mail[1].replace("\n\n", "</p><p>")));
            let text = if html.is_some() && next(2) == 0 { "" } else { &mail[1] };
            let _ = popup_code(&Input { subject: &mail[0], text, html: html.as_deref(), from_name: Some(&mail[2]), from_addr: Some("a@harbor.example"), authenticated_domain: Some("harbor.example"), ..Input::default() });
            continue;
        }
        let short = next(2) == 0;
        let whole = WHOLE[next(WHOLE.len())];
        let mut words = |most: usize| (0..next(most) + 1).map(|_| PIECES[next(PIECES.len())]).collect::<String>();
        // Often short, and often the same in the text and the HTML: one word or number too many and the
        // email has no code, and its sentences aren't read to their end.
        let (text, html, tail) = (words(if short { 2 } else { 24 }), words(if short { 2 } else { 24 }), words(3));
        let text = if short { format!("{text}\n\n{}\n\n{html}", whole) } else { text };
        let html = if short { text.clone() } else { html };
        let subject = format!("{}{}", SUBJECTS[next(SUBJECTS.len())], if next(3) == 0 { tail.as_str() } else { "" });
        let html = (next(2) == 0).then_some(html.as_str());
        let text = if html.is_some() && next(2) == 0 { "" } else { &text };
        let found_here = popup_code(&Input { subject: &subject, text, html, from_name: Some("Harbor"), from_addr: Some("a@harbor.example"), authenticated_domain: Some("harbor.example"), ..Input::default() });
        found += usize::from(found_here.is_some());
    }
    std::panic::set_hook(before);
    let broke = BROKE.load(Ordering::Relaxed);
    println!("{runs} emails, {found} with a code, {broke} broke the reading");
    assert_eq!(broke, 0);
    assert!(found as u64 > runs / 400, "too few get as far as a code: {found}");
}

/// One language of the test below: a subject about the code, one about signing in, the sentences that
/// give a code for a purpose (`{p}`; `{P}` at a sentence's start), what signs in, and what doesn't.
struct Tongue {
    names_it: &'static str,
    about: &'static str,
    and: &'static str,
    /// Where the purpose is another's, no code; where it's signing in, one.
    forms: &'static [&'static str],
    signs_in: &'static [&'static str],
    others: &'static [&'static str],
    /// What doesn't either, and stands on none of the rules' lists: no list of words is ever complete.
    unlisted: &'static [&'static str],
}

const TONGUES: &[Tongue] = &[
    Tongue {
        names_it: "Your Harbor verification code",
        about: "Sign in to Harbor",
        and: "and",
        forms: &[
            "Enter verification code 482913 {p}.", "Use this verification code {p}:\n\n482913", "Your verification code {p} is 482913.", "Your verification code {p} is:\n\n482913",
            "Your verification code is 482913. Use it {p}.", "{P}, enter the verification code below:\n\n482913", "482913 is your verification code {p}.", "Verification code: 482913\n\nUse this code {p}.",
            "482913 is your verification code.\n\nEnter the code {p}.", "@Enter this code {p}:\n\n482913", "@{P}, enter this code:\n\n482913",
        ],
        signs_in: &["to sign in", "to log in to Harbor", "to finish signing in", "to sign in to your Harbor account"],
        others: &[
            "to pay your bill", "to approve the transfer of €900", "to send the money", "to reset your password", "to change your PIN", "to turn off two-step verification", "to disable the alarm", "to close your account",
            "to delete your account", "to cancel your contract", "to give to our agent on the phone", "to read out to our support", "to pair your speaker", "to link a new device", "to sign in on your TV", "to ship your parcel",
            "to book your flight", "to manage your booking", "to vote in the election", "to sign the contract", "to withdraw cash", "to confirm your purchase", "to redeem your gift card", "to open the front door",
            "to pick up your parcel", "to remove your phone number", "to change your email address", "to recover your account", "to unsubscribe", "to add a new payee", "to accept the loan", "to confirm your order", "to export your data",
            "to place your bet",
        ],
        unlisted: &["to donate to our fund", "to submit your tax return", "to raise your credit limit", "to start the dishwasher", "to share your location", "to approve the merge", "to claim your prize", "to enrol in the trial", "to start your subscription", "to block your card", "to unlock your car", "to release the document", "to report the accident", "to accept our terms", "to move your number to us", "to grant them access", "to switch your energy supplier", "to publish the post", "to restart the server", "to apply for the visa", "to start the engine", "to enter the competition", "to authorise the refund", "to appoint a trustee", "to activate your SIM", "to renew the insurance", "to stop the subscription", "to exchange your tickets", "to see your test results", "to hand over the keys"],
    },
    Tongue {
        names_it: "Ihr Harbor Bestätigungscode",
        about: "Anmeldung bei Harbor",
        and: "und",
        forms: &[
            "Geben Sie den Bestätigungscode 482913 ein, {p}.", "Verwenden Sie diesen Bestätigungscode, {p}:\n\n482913", "Ihr Bestätigungscode, {p}, lautet 482913.", "Ihr Bestätigungscode ist 482913. Verwenden Sie ihn, {p}.",
            "482913 ist Ihr Bestätigungscode, {p}.", "Bestätigungscode: 482913\n\nGeben Sie diesen Code ein, {p}.", "@Geben Sie diesen Code ein, {p}:\n\n482913",
        ],
        signs_in: &["um sich anzumelden", "um sich bei Harbor anzumelden"],
        others: &[
            "um Ihre Rechnung zu bezahlen", "um die Überweisung freizugeben", "um das Geld zu senden", "um Ihr Passwort zurückzusetzen", "um Ihre PIN zu ändern", "um die Bestätigung in zwei Schritten auszuschalten",
            "um den Alarm zu deaktivieren", "um Ihr Konto zu schließen", "um Ihr Konto zu löschen", "um Ihren Vertrag zu kündigen", "um ihn unserem Mitarbeiter zu nennen", "um ihn am Telefon vorzulesen", "um Ihren Lautsprecher zu koppeln",
            "um ein neues Gerät zu verbinden", "um sich am Fernseher anzumelden", "um Ihr Paket zu versenden", "um Ihren Flug zu buchen", "um Ihre Buchung zu verwalten", "um abzustimmen", "um den Vertrag zu unterschreiben",
            "um Bargeld abzuheben", "um Ihren Kauf zu bestätigen", "um Ihren Gutschein einzulösen", "um die Haustür zu öffnen", "um Ihr Paket abzuholen", "um Ihre Telefonnummer zu entfernen", "um Ihre E-Mail-Adresse zu ändern",
            "um Ihr Konto wiederherzustellen", "um sich abzumelden", "um einen Empfänger hinzuzufügen", "um den Kredit anzunehmen", "um Ihre Bestellung zu bestätigen", "um Ihre Daten zu exportieren", "um Ihre Wette zu platzieren",
        ],
        unlisted: &["um zu spenden", "um Ihre Steuererklärung abzusenden", "um Ihr Limit zu erhöhen", "um Ihren Standort zu teilen", "um den Preis zu erhalten", "um Ihre Karte zu sperren", "um das Dokument freizugeben", "um den Unfall zu melden", "um den Anbieter zu wechseln", "um Ihre SIM zu aktivieren"],
    },
    Tongue {
        names_it: "Votre code de vérification Harbor",
        about: "Connexion à Harbor",
        and: "et",
        forms: &[
            "Saisissez le code de vérification 482913 {p}.", "Utilisez ce code de vérification {p} :\n\n482913", "Votre code de vérification {p} est 482913.", "Votre code de vérification est 482913. Utilisez-le {p}.",
            "{P}, saisissez le code de vérification ci-dessous :\n\n482913", "482913 est votre code de vérification {p}.", "Code de vérification : 482913\n\nUtilisez ce code {p}.", "@Saisissez ce code {p} :\n\n482913",
        ],
        signs_in: &["pour vous connecter", "pour vous connecter à Harbor"],
        others: &[
            "pour payer votre facture", "pour valider le virement", "pour envoyer l'argent", "pour réinitialiser votre mot de passe", "pour modifier votre code PIN", "pour désactiver la double authentification", "pour couper l'alarme",
            "pour fermer votre compte", "pour supprimer votre compte", "pour résilier votre contrat", "pour le donner à notre conseiller", "pour le lire au téléphone", "pour associer votre enceinte", "pour relier un nouvel appareil",
            "pour vous connecter sur votre téléviseur", "pour expédier votre colis", "pour réserver votre vol", "pour gérer votre réservation", "pour voter", "pour signer le contrat", "pour retirer des espèces", "pour confirmer votre achat",
            "pour utiliser votre bon cadeau", "pour ouvrir la porte", "pour récupérer votre colis", "pour retirer votre numéro de téléphone", "pour changer votre adresse e-mail", "pour récupérer votre compte", "pour vous désabonner",
            "pour ajouter un bénéficiaire", "pour accepter le prêt", "pour confirmer votre commande", "pour exporter vos données", "pour placer votre pari",
        ],
        unlisted: &["pour faire un don", "pour envoyer votre déclaration", "pour augmenter votre plafond", "pour partager votre position", "pour bloquer votre carte", "pour accepter les conditions", "pour activer votre carte SIM", "pour publier l'annonce"],
    },
    Tongue {
        names_it: "Tu código de verificación de Harbor",
        about: "Iniciar sesión en Harbor",
        and: "y",
        forms: &[
            "Introduce el código de verificación 482913 {p}.", "Usa este código de verificación {p}:\n\n482913", "Tu código de verificación {p} es 482913.", "Tu código de verificación es 482913. Úsalo {p}.",
            "{P}, introduce el código de verificación:\n\n482913", "482913 es tu código de verificación {p}.", "Código de verificación: 482913\n\nUsa este código {p}.", "@Introduce este código {p}:\n\n482913",
        ],
        signs_in: &["para iniciar sesión", "para iniciar sesión en Harbor"],
        others: &[
            "para pagar tu factura", "para aprobar la transferencia", "para enviar el dinero", "para restablecer tu contraseña", "para cambiar tu PIN", "para desactivar la verificación en dos pasos", "para apagar la alarma",
            "para cerrar tu cuenta", "para eliminar tu cuenta", "para cancelar tu contrato", "para dárselo a nuestro agente", "para leerlo por teléfono", "para vincular tu altavoz", "para conectar un dispositivo nuevo",
            "para iniciar sesión en tu televisor", "para enviar tu paquete", "para reservar tu vuelo", "para gestionar tu reserva", "para votar", "para firmar el contrato", "para retirar efectivo", "para confirmar tu compra",
            "para canjear tu tarjeta regalo", "para abrir la puerta", "para recoger tu paquete", "para quitar tu número de teléfono", "para cambiar tu correo electrónico", "para recuperar tu cuenta", "para darte de baja",
            "para añadir un beneficiario", "para aceptar el préstamo", "para confirmar tu pedido", "para exportar tus datos", "para hacer tu apuesta",
        ],
        unlisted: &["para donar", "para presentar tu declaración", "para aumentar tu límite", "para compartir tu ubicación", "para bloquear tu tarjeta", "para aceptar las condiciones", "para activar tu SIM", "para publicar el anuncio"],
    },
    Tongue {
        names_it: "Il tuo codice di verifica Harbor",
        about: "Verifica il tuo accesso a Harbor",
        and: "e",
        forms: &[
            "Inserisci il codice di verifica 482913 {p}.", "Usa questo codice di verifica {p}:\n\n482913", "Il tuo codice di verifica {p} è 482913.", "Il tuo codice di verifica è 482913. Usalo {p}.",
            "{P}, inserisci il codice di verifica:\n\n482913", "482913 è il tuo codice di verifica {p}.", "Codice di verifica: 482913\n\nUsa questo codice {p}.", "@Inserisci questo codice {p}:\n\n482913",
        ],
        signs_in: &["per accedere", "per accedere a Harbor"],
        others: &[
            "per pagare la bolletta", "per approvare il bonifico", "per inviare il denaro", "per reimpostare la password", "per cambiare il PIN", "per disattivare la verifica in due passaggi", "per spegnere l'allarme", "per chiudere il conto",
            "per eliminare il tuo account", "per annullare il contratto", "per darlo al nostro operatore", "per leggerlo al telefono", "per abbinare il tuo altoparlante", "per collegare un nuovo dispositivo", "per accedere sul tuo televisore",
            "per spedire il pacco", "per prenotare il volo", "per gestire la prenotazione", "per votare", "per firmare il contratto", "per prelevare contanti", "per confermare l'acquisto", "per usare il buono regalo", "per aprire la porta",
            "per ritirare il pacco", "per rimuovere il numero di telefono", "per cambiare l'indirizzo email", "per recuperare il tuo account", "per annullare l'iscrizione", "per aggiungere un beneficiario", "per accettare il prestito",
            "per confermare l'ordine", "per esportare i tuoi dati", "per piazzare la scommessa",
        ],
        unlisted: &["per donare", "per inviare la dichiarazione", "per aumentare il limite", "per condividere la posizione", "per bloccare la carta", "per accettare le condizioni", "per attivare la SIM", "per pubblicare l'annuncio"],
    },
    Tongue {
        names_it: "Seu código de verificação Harbor",
        about: "Entrar no Harbor",
        and: "e",
        forms: &[
            "Digite o código de verificação 482913 {p}.", "Use este código de verificação {p}:\n\n482913", "Seu código de verificação {p} é 482913.", "Seu código de verificação é 482913. Use-o {p}.",
            "{P}, digite o código de verificação:\n\n482913", "482913 é o seu código de verificação {p}.", "Código de verificação: 482913\n\nUse este código {p}.", "@Digite este código {p}:\n\n482913",
        ],
        signs_in: &["para entrar", "para entrar no Harbor"],
        others: &[
            "para pagar sua conta", "para aprovar a transferência", "para enviar o dinheiro", "para redefinir sua senha", "para alterar seu PIN", "para desativar a verificação em duas etapas", "para desligar o alarme", "para encerrar sua conta",
            "para excluir sua conta", "para cancelar seu contrato", "para informar ao nosso atendente", "para ler ao telefone", "para vincular sua caixa de som", "para conectar um novo dispositivo", "para entrar na sua TV",
            "para enviar sua encomenda", "para reservar seu voo", "para gerenciar sua reserva", "para votar", "para assinar o contrato", "para sacar dinheiro", "para confirmar sua compra", "para resgatar seu vale-presente", "para abrir a porta",
            "para retirar sua encomenda", "para remover seu número de telefone", "para alterar seu e-mail", "para recuperar sua conta", "para cancelar a assinatura", "para adicionar um beneficiário", "para aceitar o empréstimo",
            "para confirmar seu pedido", "para exportar seus dados", "para fazer sua aposta",
        ],
        unlisted: &["para doar", "para enviar sua declaração", "para aumentar seu limite", "para compartilhar sua localização", "para bloquear seu cartão", "para aceitar os termos", "para ativar seu chip", "para publicar o anúncio"],
    },
];

fn of_harbor(subject: &str, text: &str) -> Option<String> {
    popup_code(&Input { subject, text, from_name: Some("Harbor"), from_addr: Some("login@harbor.example"), authenticated_domain: Some("harbor.example"), ..Input::default() })
}

/// Every form a code comes in, with everything a code can be for: only what signs in gives one. The
/// purpose stands in the code's sentence, or in the one before or after it.
#[test]
fn only_signing_in_gives_a_code() {
    let (mut wrong, mut asked, mut right, mut all) = (vec![], 0, 0, 0);
    let mut missed = std::collections::BTreeSet::new();
    for t in TONGUES {
        let put = |form: &str, p: &str| {
            let big = p.chars().next().map(|c| c.to_uppercase().collect::<String>() + &p[c.len_utf8()..]).unwrap_or_default();
            let (subject, form) = form.strip_prefix('@').map_or((t.names_it, form), |form| (t.about, form));
            (subject, form.replace("{p}", p).replace("{P}", &big))
        };
        for form in t.forms {
            for p in t.others.iter().chain(t.unlisted) {
                // Alone, and after signing in: "to log in to Harbor and to pay your bill".
                let after = format!("{} {} {p}", t.signs_in[1], t.and);
                for p in [*p, after.as_str()] {
                    let (subject, text) = put(form, p);
                    asked += 1;
                    wrong.extend(of_harbor(subject, &text).map(|c| format!("{c}: {subject} / {text:?}")));
                }
            }
            for p in t.signs_in {
                let (subject, text) = put(form, p);
                all += 1;
                if of_harbor(subject, &text).as_deref() == Some("482913") { right += 1 } else { missed.insert((*form).to_owned()); }
            }
        }
        // Said in the subject, or in a sentence of its own before the code.
        let plain = t.forms.iter().find_map(|f| f.split_once(". ").map(|(plain, _)| format!("{plain}."))).expect("a sentence that only gives the code");
        assert_eq!(of_harbor(t.names_it, &plain).as_deref(), Some("482913"), "{plain}");
        for p in t.others.iter().chain(t.unlisted) {
            let named = t.names_it.to_owned();
            for (subject, text) in [
                (format!("{named} {p}"), plain.clone()),
                (named.clone(), format!("Harbor: {p}.\n\n{plain}")),
                (named.clone(), format!("{plain}\n\nHarbor: {p}.")),
                (named, format!("Harbor: {} {} {p}.\n\n{plain}", t.signs_in[1], t.and)),
            ] {
                asked += 1;
                wrong.extend(of_harbor(&subject, &text).map(|c| format!("{c}: {subject} / {text:?}")));
            }
        }
    }
    println!("{asked} traps, {} wrong; {right} of {all} that sign in", wrong.len());
    for m in &missed { println!("  not taken: {m:?}"); }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.iter().take(400).cloned().collect::<Vec<_>>().join("\n"));
    assert!(right * 2 > all, "or this tests nothing: {right} of {all}");
}

/// What two readers and the look after them found in rules that had been cleared: a payment, a password, a
/// customer's number, the end of a telephone number, somebody's own words.
#[test]
fn what_readers_found_gives_no_code() {
    let off: Vec<String> = [
        ("Your Harbor sign-in details", "Your customer number:\n\n849201\n\nEnter the login code we text you to finish signing in."),
        ("Your Harbor verification code", "Enter verification code 482913 to approve the transfer of €900 to Nora Quill."),
        ("Your Harbor verification code", "Use verification code 482913 to reset your password."),
        ("Your Harbor verification code", "Enter this verification code to turn off two-step verification:\n\n482913"),
        ("Your Harbor verification code", "If you want to close your account, use verification code 482913 to confirm."),
        ("Ihr Harbor Bestätigungscode", "Geben Sie den Bestätigungscode 482913 ein, um die Überweisung freizugeben."),
        ("Votre code de vérification Harbor", "Utilisez le code de vérification 482913 pour valider votre paiement."),
        ("Tu código de verificación de Harbor", "Introduce el código de verificación 482913 para confirmar tu transferencia."),
        ("Your Harbor verification code", "Your verification code is 482913. Use it to reset your password."),
        ("Your Harbor verification code", "Your verification code to give to our agent on the phone is: 482913"),
        ("Your Harbor sign-in details", "Use the login code in your authenticator app to sign in as:\n\n849201"),
        ("We've received your request about your login code", "Your message:\n\nHello. I enter verification code 482913 to sign in and nothing happens."),
        ("Your verification code", "Enter verification code 482913 to approve your $2,400 bank transfer to Acme."),
        ("Confirm your payment", "Enter this code to confirm your payment of $85:\n\n482913"),
        ("Your Harbor sign-in code", "Your sign-in code is 482913.\n\nSign in on your device using this code."),
        ("New device verification code", "Your verification code is 482913. It expires in 10 minutes."),
        ("Your Harbor login code", "We sent your login code to the phone ending in:\n4821\n\nEnter this code on the login page within 10 minutes."),
        ("Your Harbor confirmation code", "Your confirmation code is K7Q2MX.\n\nUse the Harbor app to sign in and manage your booking."),
        ("Harbor: Your verification code issue", "We received your message: \"I tried to enter the verification code 482913 to log in.\""),
        ("Your Harbor sign-in code", "Your sign-in code (482913) was entered at 14:02 UTC."),
        ("Your question about your Harbor login code", "Your message:\n\nHello. Your login code is 482913. That doesn't work."),
        ("Your question about your Harbor login code", "You wrote:\n\nHi. My login code is 482913. It fails."),
        ("Your question about your Harbor login code", "Your request:\n\nPlease help. Verification code: 482913. It says wrong code."),
    ]
    .iter()
    .filter_map(|(subject, text)| of_harbor(subject, text).map(|c| format!("{c}: {subject} / {text:?}")))
    .collect();
    assert!(off.is_empty(), "{}", off.join("\n"));
}

/// A long repetitive email is still read promptly.
#[test]
fn long_repetitive_email_stays_fast() {
    let start = std::time::Instant::now();
    let text = "Your account update summary for this week. ".repeat(100);
    let html = format!("<p>{text}</p>");
    let _ = popup_code(&Input { subject: "Your login code", text: &text, html: Some(&html), from_name: Some("Harbor"), from_addr: Some("auth@harbor.example"), authenticated_domain: Some("harbor.example"), ..Input::default() });
    assert!(start.elapsed().as_secs() < 6, "{:?}", start.elapsed());
}
