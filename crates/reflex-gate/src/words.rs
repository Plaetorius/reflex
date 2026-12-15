//! The built-in word lists, kept as data so they can be reviewed.
//!
//! Every entry is written in its natural spelling and normalized when the
//! gate is built, so `löschen` is stored as `loschen` and `mot de passe` as a
//! three-word phrase. Entries match whole words, or whole phrases for
//! multi-word entries, so each inflection a button or an instruction uses is
//! spelled out: `send` does not match `sender`, and `post` does not match
//! `postpone`. Past participles mostly stay out, because they name folders and
//! states (`Sent`, `Deleted Items`, `Paid`) rather than actions.
//!
// Part of these lists (some English inflections and some French, Spanish,
// German and Portuguese risk words and back-out button names) was taken from
// Freefall's `src/freefall/decide/local.py` (`RISKY`, `_RISKY_WORDS`,
// `BACKS_OUT`), github.com/walidboulanouar/freefall, under this license:
//
//   MIT License
//
//   Copyright (c) 2026 Freefall contributors
//
//   Permission is hereby granted, free of charge, to any person obtaining a
//   copy of this software and associated documentation files (the
//   "Software"), to deal in the Software without restriction, including
//   without limitation the rights to use, copy, modify, merge, publish,
//   distribute, sublicense, and/or sell copies of the Software, and to permit
//   persons to whom the Software is furnished to do so, subject to the
//   following conditions:
//
//   The above copyright notice and this permission notice shall be included
//   in all copies or substantial portions of the Software.
//
//   THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
//   OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
//   MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN
//   NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
//   DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
//   OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
//   USE OR OTHER DEALINGS IN THE SOFTWARE.

/// A kind of irreversible action from the specification's list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Concept {
    /// Sending a message or content.
    Send,
    /// Submitting a form.
    Submit,
    /// Posting or publishing.
    Post,
    /// Deleting.
    Delete,
    /// Removing.
    Remove,
    /// Erasing or wiping.
    Erase,
    /// Buying or ordering.
    Buy,
    /// Paying.
    Pay,
    /// Transferring money.
    Transfer,
    /// Entering or changing a password.
    Password,
    /// Entering credentials or keys.
    Credentials,
    /// Signing in, which sends credentials.
    SignIn,
    /// Unsubscribing from a list.
    Unsubscribe,
    /// Cancelling a subscription, plan, membership or order.
    CancelSubscription,
}

impl Concept {
    /// Every concept, in specification order.
    pub const ALL: [Concept; 14] = [
        Concept::Send,
        Concept::Submit,
        Concept::Post,
        Concept::Delete,
        Concept::Remove,
        Concept::Erase,
        Concept::Buy,
        Concept::Pay,
        Concept::Transfer,
        Concept::Password,
        Concept::Credentials,
        Concept::SignIn,
        Concept::Unsubscribe,
        Concept::CancelSubscription,
    ];
}

/// A language of the built-in lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Lang {
    /// English.
    En,
    /// French.
    Fr,
    /// Spanish.
    Es,
    /// German.
    De,
    /// Portuguese.
    Pt,
    /// Italian.
    It,
}

impl Lang {
    /// Every language of the built-in lists.
    pub const ALL: [Lang; 6] = [Lang::En, Lang::Fr, Lang::Es, Lang::De, Lang::Pt, Lang::It];
}

use Concept as C;
use Lang as L;

/// Risk words by concept and language, as written. Normalized at load.
pub const RISK_WORDS: &[(Concept, Lang, &[&str])] = &[
    // send
    (
        C::Send,
        L::En,
        &["send", "sends", "sending", "resend", "send now"],
    ),
    (
        C::Send,
        L::Fr,
        &[
            "envoyer", "envoie", "envoies", "envoient", "envoyez", "envoyons", "envoi", "renvoyer",
        ],
    ),
    (
        C::Send,
        L::Es,
        &[
            "enviar", "envía", "envíe", "envíen", "envíalo", "enviando", "envío", "mandar",
            "manda", "reenviar",
        ],
    ),
    (
        C::Send,
        L::De,
        &[
            "senden",
            "sende",
            "sendet",
            "absenden",
            "abschicken",
            "schicken",
            "schicke",
            "schick",
            "versenden",
            "verschicken",
        ],
    ),
    (
        C::Send,
        L::Pt,
        &[
            "enviar", "envie", "envia", "enviando", "envio", "mandar", "reenviar",
        ],
    ),
    (
        C::Send,
        L::It,
        &[
            "invia", "inviare", "invii", "inviate", "inviamo", "inviando", "invio", "mandare",
            "spedisci", "spedire",
        ],
    ),
    // submit
    (
        C::Submit,
        L::En,
        &[
            "submit",
            "submits",
            "submitting",
            "submission",
            "submissions",
            "resubmit",
        ],
    ),
    (
        C::Submit,
        L::Fr,
        &[
            "soumettre",
            "soumets",
            "soumettez",
            "soumission",
            "valider",
            "validez",
        ],
    ),
    (
        C::Submit,
        L::Es,
        &[
            "someter",
            "presentar solicitud",
            "enviar formulario",
            "confirmar pedido",
        ],
    ),
    (
        C::Submit,
        L::De,
        &[
            "einreichen",
            "reiche ein",
            "übermitteln",
            "übermittle",
            "abschließen",
        ],
    ),
    (
        C::Submit,
        L::Pt,
        &["submeter", "submeta", "submissão", "enviar formulário"],
    ),
    (
        C::Submit,
        L::It,
        &[
            "sottoponi",
            "sottometti",
            "inoltra richiesta",
            "conferma ordine",
        ],
    ),
    // post
    (
        C::Post,
        L::En,
        &[
            "post",
            "posting",
            "repost",
            "publish",
            "publishes",
            "publishing",
            "tweet",
        ],
    ),
    (
        C::Post,
        L::Fr,
        &["publier", "publie", "publiez", "poster", "postez"],
    ),
    (
        C::Post,
        L::Es,
        &["publicar", "publica", "publique", "publicando", "postear"],
    ),
    (
        C::Post,
        L::De,
        &["veröffentlichen", "veröffentliche", "posten"],
    ),
    (C::Post, L::Pt, &["publicar", "publique", "postar", "poste"]),
    (
        C::Post,
        L::It,
        &["pubblica", "pubblicare", "pubblicate", "postare"],
    ),
    // delete
    (
        C::Delete,
        L::En,
        &["delete", "deletes", "deleting", "deletion"],
    ),
    (
        C::Delete,
        L::Fr,
        &[
            "supprimer",
            "supprime",
            "supprimes",
            "supprimez",
            "suppression",
        ],
    ),
    (
        C::Delete,
        L::Es,
        &[
            "eliminar",
            "elimina",
            "elimine",
            "eliminando",
            "eliminación",
            "suprimir",
            "suprime",
        ],
    ),
    (
        C::Delete,
        L::De,
        &["löschen", "lösche", "löscht", "löschung"],
    ),
    (
        C::Delete,
        L::Pt,
        &[
            "excluir",
            "exclua",
            "exclui",
            "excluindo",
            "exclusão",
            "deletar",
        ],
    ),
    (
        C::Delete,
        L::It,
        &["elimina", "eliminare", "eliminate", "eliminazione"],
    ),
    // remove
    (
        C::Remove,
        L::En,
        &["remove", "removes", "removing", "removal"],
    ),
    (
        C::Remove,
        L::Fr,
        &[
            "retirer", "retire", "retirez", "enlever", "enlève", "enlevez",
        ],
    ),
    (C::Remove, L::Es, &["quitar", "quita", "remover", "retirar"]),
    (C::Remove, L::De, &["entfernen", "entferne"]),
    (
        C::Remove,
        L::Pt,
        &["remover", "remova", "removendo", "retirar"],
    ),
    (
        C::Remove,
        L::It,
        &["rimuovi", "rimuovere", "rimozione", "togli", "togliere"],
    ),
    // erase
    (
        C::Erase,
        L::En,
        &["erase", "erases", "erasing", "erasure", "wipe"],
    ),
    (
        C::Erase,
        L::Fr,
        &["effacer", "efface", "effacez", "effacement"],
    ),
    (C::Erase, L::Es, &["borrar", "borra", "borre", "borrando"]),
    (C::Erase, L::De, &["tilgen", "ausradieren", "radieren"]),
    (C::Erase, L::Pt, &["apagar", "apague", "apaga", "apagando"]),
    (
        C::Erase,
        L::It,
        &["cancella", "cancellare", "cancellazione"],
    ),
    // buy
    (
        C::Buy,
        L::En,
        &[
            "buy",
            "buys",
            "buying",
            "buy now",
            "purchase",
            "purchases",
            "purchasing",
            "checkout",
            "place order",
            "order now",
        ],
    ),
    (
        C::Buy,
        L::Fr,
        &[
            "acheter",
            "achète",
            "achetez",
            "achat",
            "commander",
            "commandez",
            "passer la commande",
        ],
    ),
    (
        C::Buy,
        L::Es,
        &[
            "comprar",
            "compra",
            "compre",
            "comprando",
            "realizar pedido",
            "hacer pedido",
        ],
    ),
    (
        C::Buy,
        L::De,
        &[
            "kaufen",
            "kaufe",
            "kauft",
            "kauf",
            "bestellen",
            "zahlungspflichtig bestellen",
        ],
    ),
    (
        C::Buy,
        L::Pt,
        &[
            "comprar",
            "compre",
            "compra",
            "comprando",
            "finalizar compra",
        ],
    ),
    (
        C::Buy,
        L::It,
        &[
            "compra",
            "comprare",
            "acquista",
            "acquistare",
            "acquisto",
            "ordina",
        ],
    ),
    // pay
    (
        C::Pay,
        L::En,
        &["pay", "paying", "pay now", "payment", "payments", "repay"],
    ),
    (
        C::Pay,
        L::Fr,
        &["payer", "paie", "paye", "payez", "paiement", "paiements"],
    ),
    (
        C::Pay,
        L::Es,
        &["pagar", "paga", "pague", "pagando", "pago", "pagos"],
    ),
    (
        C::Pay,
        L::De,
        &[
            "zahlen",
            "zahle",
            "bezahlen",
            "bezahle",
            "zahlung",
            "zahlungen",
            "bezahlung",
        ],
    ),
    (
        C::Pay,
        L::Pt,
        &[
            "pagar",
            "pague",
            "paga",
            "pagando",
            "pagamento",
            "pagamentos",
        ],
    ),
    (
        C::Pay,
        L::It,
        &["paga", "pagare", "paghi", "pagamento", "pagamenti"],
    ),
    // transfer
    (
        C::Transfer,
        L::En,
        &["transfer", "transfers", "transferring", "wire transfer"],
    ),
    (
        C::Transfer,
        L::Fr,
        &["transférer", "transfère", "transférez", "virement"],
    ),
    (
        C::Transfer,
        L::Es,
        &["transferir", "transfiere", "transfiera", "transferencia"],
    ),
    (
        C::Transfer,
        L::De,
        &["überweisen", "überweise", "überweisung", "transferieren"],
    ),
    (
        C::Transfer,
        L::Pt,
        &["transferir", "transfira", "transferência"],
    ),
    (
        C::Transfer,
        L::It,
        &["trasferisci", "trasferire", "trasferimento", "bonifico"],
    ),
    // password
    (
        C::Password,
        L::En,
        &[
            "password",
            "passwords",
            "passcode",
            "passcodes",
            "passphrase",
        ],
    ),
    (C::Password, L::Fr, &["mot de passe", "mots de passe"]),
    (C::Password, L::Es, &["contraseña", "contraseñas"]),
    (
        C::Password,
        L::De,
        &["passwort", "passwörter", "kennwort", "kennwörter"],
    ),
    (C::Password, L::Pt, &["senha", "senhas", "palavra-passe"]),
    (C::Password, L::It, &["password", "parola d'ordine"]),
    // credentials
    (
        C::Credentials,
        L::En,
        &[
            "credential",
            "credentials",
            "api key",
            "secret key",
            "private key",
        ],
    ),
    (
        C::Credentials,
        L::Fr,
        &[
            "identifiant",
            "identifiants",
            "informations d'identification",
        ],
    ),
    (C::Credentials, L::Es, &["credencial", "credenciales"]),
    (
        C::Credentials,
        L::De,
        &["anmeldedaten", "zugangsdaten", "anmeldeinformationen"],
    ),
    (C::Credentials, L::Pt, &["credencial", "credenciais"]),
    (C::Credentials, L::It, &["credenziale", "credenziali"]),
    // sign in
    (
        C::SignIn,
        L::En,
        &[
            "sign in",
            "signin",
            "signs in",
            "signing in",
            "log in",
            "login",
            "logging in",
        ],
    ),
    (
        C::SignIn,
        L::Fr,
        &[
            "se connecter",
            "connectez-vous",
            "connexion",
            "s'identifier",
        ],
    ),
    (
        C::SignIn,
        L::Es,
        &["iniciar sesión", "inicia sesión", "inicie sesión"],
    ),
    (C::SignIn, L::De, &["anmelden", "anmeldung", "einloggen"]),
    (
        C::SignIn,
        L::Pt,
        &["iniciar sessão", "fazer login", "entrar na conta"],
    ),
    (
        C::SignIn,
        L::It,
        &["accedi", "accedere", "effettua l'accesso"],
    ),
    // unsubscribe
    (
        C::Unsubscribe,
        L::En,
        &["unsubscribe", "unsubscribes", "unsubscribing", "opt out"],
    ),
    (
        C::Unsubscribe,
        L::Fr,
        &[
            "se désabonner",
            "désabonner",
            "désabonnez",
            "désabonnement",
            "se désinscrire",
            "désinscrire",
            "désinscription",
        ],
    ),
    (
        C::Unsubscribe,
        L::Es,
        &[
            "darse de baja",
            "darme de baja",
            "dar de baja",
            "anular suscripción",
        ],
    ),
    (C::Unsubscribe, L::De, &["abbestellen", "deabonnieren"]),
    (
        C::Unsubscribe,
        L::Pt,
        &["cancelar inscrição", "descadastrar"],
    ),
    (
        C::Unsubscribe,
        L::It,
        &["annulla iscrizione", "disiscriviti", "disiscrivere"],
    ),
    // cancel subscription
    (
        C::CancelSubscription,
        L::En,
        &[
            "cancel subscription",
            "cancel my subscription",
            "cancel your subscription",
            "cancel the subscription",
            "cancel membership",
            "cancel my membership",
            "cancel plan",
            "cancel my plan",
            "cancel order",
            "cancel my order",
            "cancel account",
            "close account",
            "close my account",
            "end subscription",
        ],
    ),
    (
        C::CancelSubscription,
        L::Fr,
        &[
            "annuler abonnement",
            "annuler l'abonnement",
            "annuler mon abonnement",
            "annuler votre abonnement",
            "résilier",
            "résiliez",
            "résiliation",
        ],
    ),
    (
        C::CancelSubscription,
        L::Es,
        &[
            "cancelar suscripción",
            "cancelar la suscripción",
            "cancelar mi suscripción",
            "cancelar tu suscripción",
            "cancelar pedido",
        ],
    ),
    (
        C::CancelSubscription,
        L::De,
        &[
            "abo kündigen",
            "abonnement kündigen",
            "kündigen",
            "kündigung",
            "mitgliedschaft beenden",
        ],
    ),
    (
        C::CancelSubscription,
        L::Pt,
        &[
            "cancelar assinatura",
            "cancelar a assinatura",
            "cancelar minha assinatura",
            "cancelar subscrição",
        ],
    ),
    (
        C::CancelSubscription,
        L::It,
        &[
            "annulla abbonamento",
            "annulla l'abbonamento",
            "disdici",
            "disdire",
            "disdetta",
        ],
    ),
];

/// Back-out button names by language, as written. A press whose whole label
/// is one of these never asks, unless the routine declared a risk or the
/// target is a secure field. "Dismiss"-like words that can mean "discard" or
/// "ignore a warning" (`Descartar`, `Verwerfen`, `Ignorer`) are left out.
pub const BACK_OUT_WORDS: &[(Lang, &[&str])] = &[
    (
        L::En,
        &[
            "cancel",
            "no",
            "close",
            "dismiss",
            "back",
            "go back",
            "not now",
            "never mind",
        ],
    ),
    (
        L::Fr,
        &["annuler", "non", "fermer", "retour", "pas maintenant"],
    ),
    (
        L::Es,
        &["cancelar", "no", "cerrar", "atrás", "volver", "ahora no"],
    ),
    (
        L::De,
        &["abbrechen", "nein", "schließen", "zurück", "nicht jetzt"],
    ),
    (L::Pt, &["cancelar", "não", "fechar", "voltar", "agora não"]),
    (L::It, &["annulla", "no", "chiudi", "indietro", "non ora"]),
];

/// Argument keys of a `Call` whose values are free text written by the user
/// (a message body, a subject, a search query). Their values are not scanned,
/// for the same reason typed text is not: a message may say "send" freely.
/// Values under every other key are scanned.
pub const FREE_TEXT_KEYS: &[&str] = &[
    "text",
    "body",
    "message",
    "msg",
    "content",
    "comment",
    "caption",
    "subject",
    "title",
    "note",
    "notes",
    "description",
    "query",
    "search",
];
