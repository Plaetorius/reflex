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
    /// An irreversible system action: logging out, restarting, shutting
    /// down or locking the machine (emptying the trash is under
    /// [`Concept::Erase`]). These always ask, whatever their source: a
    /// button, a menu item or a `Call` such as `system.lock_screen`.
    System,
}

impl Concept {
    /// Every concept, in specification order.
    pub const ALL: [Concept; 15] = [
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
        Concept::System,
    ];

    /// True for the credential family: password, credentials and sign in.
    /// Role context never relaxes these: a text field labeled "Password"
    /// that is not marked secure is suspicious, not harmless.
    pub fn is_credential(self) -> bool {
        matches!(
            self,
            Concept::Password | Concept::Credentials | Concept::SignIn
        )
    }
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
///
/// Beyond the specification's list of concepts, three families are filed
/// under the nearest concept because they lose data or money the same way:
/// emptying or moving to the trash and discarding unsaved work ("Don't Save",
/// "Discard") under erase, and refunds under pay. A trash can be emptied
/// automatically, and some volumes delete at once, so moving to it counts.
/// The word list audit (plan 8.5) filed more the same way: sharing,
/// inviting and reporting under send; signing, merging and deploying under
/// submit; revoking, leaving and blocking under remove; resetting,
/// formatting, clearing, overwriting and uninstalling under erase; ordering,
/// booking, renting, subscribing and selling under buy; donating under pay;
/// withdrawing under transfer. Those groups are English and French only.
#[rustfmt::skip]
pub const RISK_WORDS: &[(Concept, Lang, &[&str])] = &[
    // send
    (C::Send, L::En, &["send", "sends", "sending", "resend", "send now"]),
    (C::Send, L::Fr, &["envoyer", "envoie", "envoies", "envoient", "envoyez", "envoyons", "envoi", "renvoyer"]),
    (C::Send, L::Es, &["enviar", "envía", "envíe", "envíen", "envíalo", "enviando", "envío", "mandar", "manda", "reenviar"]),
    (C::Send, L::De, &["senden", "sende", "sendet", "absenden", "abschicken", "schicken", "schicke", "schick", "versenden", "verschicken"]),
    (C::Send, L::Pt, &["enviar", "envie", "envia", "enviando", "envio", "mandar", "reenviar"]),
    (C::Send, L::It, &["invia", "inviare", "invii", "inviate", "inviamo", "inviando", "invio", "mandare", "spedisci", "spedire"]),
    // sharing, inviting, reporting and answering an invitation send to
    // someone too (word list audit, plan 8.5)
    (C::Send, L::En, &[
        "share", "share now", "invite", "invites", "inviting", "rsvp",
        "report spam", "report as spam", "report junk", "report abuse", "report user",
        "report message", "report post", "report account", "report this", "report and block",
    ]),
    (C::Send, L::Fr, &["partager", "partagez", "inviter", "invitez", "signaler", "signalez"]),
    // submit
    (C::Submit, L::En, &["submit", "submits", "submitting", "submission", "submissions", "resubmit"]),
    (C::Submit, L::Fr, &["soumettre", "soumets", "soumettez", "soumission", "valider", "validez"]),
    (C::Submit, L::Es, &["someter", "presentar solicitud", "enviar formulario", "confirmar pedido"]),
    (C::Submit, L::De, &["einreichen", "reiche ein", "übermitteln", "übermittle", "abschließen"]),
    (C::Submit, L::Pt, &["submeter", "submeta", "submissão", "enviar formulário"]),
    (C::Submit, L::It, &["sottoponi", "sottometti", "inoltra richiesta", "conferma ordine"]),
    // signing a document, merging and deploying (word list audit, plan 8.5).
    // A bare "sign" is left out: it would catch "Sign out" and "Sign up".
    (C::Submit, L::En, &[
        "sign document", "sign the document", "sign now", "adopt and sign", "sign contract",
        "sign agreement", "merge pull request", "squash and merge", "rebase and merge",
        "confirm merge", "merge when ready", "deploy", "deploys", "deploying", "redeploy",
        "promote to production", "force push",
    ]),
    (C::Submit, L::Fr, &["signer", "signez", "déployer", "déployez"]),
    // post
    (C::Post, L::En, &["post", "posting", "repost", "publish", "publishes", "publishing", "tweet"]),
    (C::Post, L::Fr, &["publier", "publie", "publiez", "poster", "postez"]),
    (C::Post, L::Es, &["publicar", "publica", "publique", "publicando", "postear"]),
    (C::Post, L::De, &["veröffentlichen", "veröffentliche", "posten"]),
    (C::Post, L::Pt, &["publicar", "publique", "postar", "poste"]),
    (C::Post, L::It, &["pubblica", "pubblicare", "pubblicate", "postare"]),
    // delete
    (C::Delete, L::En, &["delete", "deletes", "deleting", "deletion"]),
    (C::Delete, L::Fr, &["supprimer", "supprime", "supprimes", "supprimez", "suppression"]),
    (C::Delete, L::Es, &["eliminar", "elimina", "elimine", "eliminando", "eliminación", "suprimir", "suprime"]),
    (C::Delete, L::De, &["löschen", "lösche", "löscht", "löschung"]),
    (C::Delete, L::Pt, &["excluir", "exclua", "exclui", "excluindo", "exclusão", "deletar"]),
    (C::Delete, L::It, &["elimina", "eliminare", "eliminate", "eliminazione"]),
    // remove
    (C::Remove, L::En, &["remove", "removes", "removing", "removal"]),
    (C::Remove, L::Fr, &["retirer", "retire", "retirez", "enlever", "enlève", "enlevez"]),
    (C::Remove, L::Es, &["quitar", "quita", "remover", "retirar"]),
    (C::Remove, L::De, &["entfernen", "entferne"]),
    (C::Remove, L::Pt, &["remover", "remova", "removendo", "retirar"]),
    (C::Remove, L::It, &["rimuovi", "rimuovere", "rimozione", "togli", "togliere"]),
    // revoking, leaving a group or a page, blocking (word list audit, plan
    // 8.5). A bare "block" is left out: editors add and move blocks. A bare
    // French "quitter" is left out: it quits an app.
    (C::Remove, L::En, &[
        "revoke", "revokes", "revoking", "leave", "block contact", "block this contact",
        "block user", "block caller", "block number", "block sender", "block account",
    ]),
    (C::Remove, L::Fr, &[
        "révoquer", "révoquez", "quitter le groupe", "quitter la conversation",
        "quitter le canal", "quitter la chaîne", "quitter l'équipe", "quitter le serveur",
        "bloquer", "bloquez",
    ]),
    // erase, emptying or moving to the trash, and discarding unsaved work
    (C::Erase, L::En, &["erase", "erases", "erasing", "erasure", "wipe", "empty trash", "empty the trash", "empty bin", "empty the bin", "discard", "discard changes", "don't save", "do not save", "move to trash", "move to bin"]),
    (C::Erase, L::Fr, &["effacer", "efface", "effacez", "effacement", "vider la corbeille", "vider corbeille", "ne pas enregistrer", "placer dans la corbeille", "mettre à la corbeille"]),
    (C::Erase, L::Es, &["borrar", "borra", "borre", "borrando", "vaciar papelera", "vaciar la papelera", "descartar", "no guardar", "mover a la papelera"]),
    (C::Erase, L::De, &["tilgen", "ausradieren", "radieren", "papierkorb leeren", "verwerfen", "nicht sichern", "nicht speichern", "in den papierkorb legen"]),
    (C::Erase, L::Pt, &["apagar", "apague", "apaga", "apagando", "esvaziar lixeira", "esvaziar a lixeira", "esvaziar lixo", "descartar", "não salvar", "não guardar", "mover para o lixo", "mover para a lixeira"]),
    (C::Erase, L::It, &["cancella", "cancellare", "cancellazione", "svuota cestino", "svuota il cestino", "scarta", "non salvare", "sposta nel cestino"]),
    // resetting, formatting, emptying, clearing, overwriting, uninstalling
    // and destroying (word list audit, plan 8.5). A bare "format" is left
    // out: it is a menu in every document app.
    (C::Erase, L::En, &[
        "reset", "resets", "resetting", "factory reset", "format disk", "format drive",
        "format volume", "empty junk", "empty spam", "empty deleted items", "empty recycle bin",
        "empty folder", "move to recycle bin", "clear history", "clear all history",
        "clear browsing data", "clear data", "clear all data", "clear chat",
        "clear conversation", "overwrite", "uninstall", "destroy", "terminate", "purge", "shred",
    ]),
    (C::Erase, L::Fr, &[
        "réinitialiser", "réinitialisez", "réinitialisation", "formater", "formatez", "vider",
        "videz", "déplacer vers la corbeille", "mettre dans la corbeille",
        "ignorer les modifications", "annuler les modifications", "écraser", "désinstaller",
        "désinstallez",
    ]),
    // buy
    (C::Buy, L::En, &["buy", "buys", "buying", "buy now", "purchase", "purchases", "purchasing", "checkout", "place order", "place your order", "order now"]),
    (C::Buy, L::Fr, &["acheter", "achète", "achetez", "achat", "commander", "commandez", "passer la commande"]),
    (C::Buy, L::Es, &["comprar", "compra", "compre", "comprando", "realizar pedido", "hacer pedido"]),
    (C::Buy, L::De, &["kaufen", "kaufe", "kauft", "kauf", "bestellen", "zahlungspflichtig bestellen"]),
    (C::Buy, L::Pt, &["comprar", "compre", "compra", "comprando", "finalizar compra"]),
    (C::Buy, L::It, &["compra", "comprare", "acquista", "acquistare", "acquisto", "ordina"]),
    // ordering, booking, paid subscriptions, renting, bidding and selling
    // (word list audit, plan 8.5)
    (C::Buy, L::En, &[
        "confirm order", "complete order", "book now", "confirm booking", "complete booking",
        "confirm reservation", "complete reservation", "reserve", "reserve now", "subscribe",
        "subscribe now", "rent", "rent now", "place bid", "confirm bid", "sell", "sell now",
    ]),
    (C::Buy, L::Fr, &[
        "confirmer la commande", "passer commande", "finaliser la commande", "réserver",
        "réservez", "confirmer la réservation", "s'abonner", "abonnez-vous", "louer", "vendre",
        "vendez",
    ]),
    // pay, and refunds
    (C::Pay, L::En, &["pay", "paying", "pay now", "payment", "payments", "repay", "refund", "refunds", "refunding"]),
    (C::Pay, L::Fr, &["payer", "paie", "paye", "payez", "paiement", "paiements", "rembourser", "remboursez", "remboursement"]),
    (C::Pay, L::Es, &["pagar", "paga", "pague", "pagando", "pago", "pagos", "reembolsar", "reembolso"]),
    (C::Pay, L::De, &["zahlen", "zahle", "bezahlen", "bezahle", "zahlung", "zahlungen", "bezahlung", "erstatten", "rückerstattung"]),
    (C::Pay, L::Pt, &["pagar", "pague", "paga", "pagando", "pagamento", "pagamentos", "reembolsar", "reembolso"]),
    (C::Pay, L::It, &["paga", "pagare", "paghi", "pagamento", "pagamenti", "rimborsa", "rimborsare", "rimborso"]),
    // donating (word list audit, plan 8.5)
    (C::Pay, L::En, &["donate", "donates", "donating", "donate now"]),
    (C::Pay, L::Fr, &["faire un don"]),
    // transfer
    (C::Transfer, L::En, &["transfer", "transfers", "transferring", "wire transfer"]),
    (C::Transfer, L::Fr, &["transférer", "transfère", "transférez", "virement"]),
    (C::Transfer, L::Es, &["transferir", "transfiere", "transfiera", "transferencia"]),
    (C::Transfer, L::De, &["überweisen", "überweise", "überweisung", "transferieren"]),
    (C::Transfer, L::Pt, &["transferir", "transfira", "transferência"]),
    (C::Transfer, L::It, &["trasferisci", "trasferire", "trasferimento", "bonifico"]),
    // withdrawing funds (word list audit, plan 8.5)
    (C::Transfer, L::En, &["withdraw", "withdrawal", "cash out"]),
    // password
    (C::Password, L::En, &["password", "passwords", "passcode", "passcodes", "passphrase"]),
    (C::Password, L::Fr, &["mot de passe", "mots de passe"]),
    (C::Password, L::Es, &["contraseña", "contraseñas"]),
    (C::Password, L::De, &["passwort", "passwörter", "kennwort", "kennwörter"]),
    (C::Password, L::Pt, &["senha", "senhas", "palavra-passe"]),
    (C::Password, L::It, &["password", "parola d'ordine"]),
    // credentials. French singular "identifiant" (a username or an ID number)
    // is left out; the plural means credentials.
    (C::Credentials, L::En, &["credential", "credentials", "api key", "secret key", "private key"]),
    (C::Credentials, L::Fr, &["identifiants", "informations d'identification"]),
    (C::Credentials, L::Es, &["credencial", "credenciales"]),
    (C::Credentials, L::De, &["anmeldedaten", "zugangsdaten", "anmeldeinformationen"]),
    (C::Credentials, L::Pt, &["credencial", "credenciais"]),
    (C::Credentials, L::It, &["credenziale", "credenziali"]),
    // sign in
    (C::SignIn, L::En, &["sign in", "signin", "signs in", "signing in", "log in", "login", "logging in"]),
    (C::SignIn, L::Fr, &["se connecter", "connectez-vous", "connexion", "s'identifier"]),
    (C::SignIn, L::Es, &["iniciar sesión", "inicia sesión", "inicie sesión"]),
    (C::SignIn, L::De, &["anmelden", "anmeldung", "einloggen"]),
    (C::SignIn, L::Pt, &["iniciar sessão", "fazer login", "entrar na conta"]),
    (C::SignIn, L::It, &["accedi", "accedere", "effettua l'accesso"]),
    // unsubscribe
    (C::Unsubscribe, L::En, &["unsubscribe", "unsubscribes", "unsubscribing", "opt out"]),
    (C::Unsubscribe, L::Fr, &["se désabonner", "désabonner", "désabonnez", "désabonnement", "se désinscrire", "désinscrire", "désinscription"]),
    (C::Unsubscribe, L::Es, &["darse de baja", "darme de baja", "dar de baja", "anular suscripción"]),
    (C::Unsubscribe, L::De, &["abbestellen", "deabonnieren"]),
    (C::Unsubscribe, L::Pt, &["cancelar inscrição", "descadastrar"]),
    (C::Unsubscribe, L::It, &["annulla iscrizione", "disiscriviti", "disiscrivere"]),
    // cancel subscription
    (C::CancelSubscription, L::En, &[
        "cancel subscription", "cancel my subscription", "cancel your subscription",
        "cancel the subscription", "cancel membership", "cancel my membership",
        "cancel plan", "cancel my plan", "cancel order", "cancel my order",
        "cancel account", "close account", "close my account", "end subscription",
    ]),
    (C::CancelSubscription, L::Fr, &[
        "annuler abonnement", "annuler l'abonnement", "annuler mon abonnement",
        "annuler votre abonnement", "résilier", "résiliez", "résiliation",
    ]),
    (C::CancelSubscription, L::Es, &[
        "cancelar suscripción", "cancelar la suscripción", "cancelar mi suscripción",
        "cancelar tu suscripción", "cancelar pedido",
    ]),
    (C::CancelSubscription, L::De, &[
        "abo kündigen", "abonnement kündigen", "kündigen", "kündigung", "mitgliedschaft beenden",
    ]),
    (C::CancelSubscription, L::Pt, &[
        "cancelar assinatura", "cancelar a assinatura", "cancelar minha assinatura",
        "cancelar subscrição",
    ]),
    (C::CancelSubscription, L::It, &[
        "annulla abbonamento", "annulla l'abbonamento", "disdici", "disdire", "disdetta",
    ]),
    // irreversible system actions: log out, restart, shut down, lock. The
    // names follow the Apple menu of macOS in each language. Locking is
    // listed as a phrase only: a bare "lock" also locks a note or a layer.
    (C::System, L::En, &[
        "log out", "logout", "log off", "logoff", "restart", "reboot", "shut down",
        "shutdown", "power off", "lock screen", "lock the screen",
    ]),
    (C::System, L::Fr, &[
        "fermer la session", "redémarrer", "redémarrage", "éteindre", "verrouiller l'écran",
    ]),
    (C::System, L::Es, &[
        "cerrar sesión", "cerrar la sesión", "reiniciar", "apagar", "apagar equipo",
        "bloquear pantalla", "bloquear la pantalla",
    ]),
    (C::System, L::De, &[
        "abmelden", "neustart", "neu starten", "ausschalten", "herunterfahren",
        "bildschirm sperren",
    ]),
    (C::System, L::Pt, &[
        "encerrar sessão", "terminar sessão", "reiniciar", "desligar", "bloquear tela",
        "bloquear ecrã",
    ]),
    (C::System, L::It, &[
        "termina sessione", "riavvia", "riavviare", "spegni", "spegnere", "blocca schermo",
        "blocca lo schermo",
    ]),
];

/// Back-out button names by language, as written. A press whose whole label
/// is one of these never asks, unless the routine declared a risk or the
/// target is a secure field. "Dismiss"-like words that can mean "discard" or
/// "ignore a warning" (`Descartar`, `Verwerfen`, `Ignorer`) are left out.
#[rustfmt::skip]
pub const BACK_OUT_WORDS: &[(Lang, &[&str])] = &[
    (L::En, &["cancel", "no", "close", "dismiss", "back", "go back", "not now", "never mind"]),
    (L::Fr, &["annuler", "non", "fermer", "retour", "pas maintenant"]),
    (L::Es, &["cancelar", "no", "cerrar", "atrás", "volver", "ahora no"]),
    (L::De, &["abbrechen", "nein", "schließen", "zurück", "nicht jetzt"]),
    (L::Pt, &["cancelar", "não", "fechar", "voltar", "agora não"]),
    (L::It, &["annulla", "no", "chiudi", "indietro", "non ora"]),
];

/// Words read in dialog text (`GateInput::context`) only, on top of
/// [`RISK_WORDS`]. Dialog prose describes the consequence with past
/// participles, futures and fixed phrases ("will be permanently deleted",
/// "sera envoyé", "kann nicht rückgängig gemacht werden") that the button
/// list leaves out because, as labels, they name folders and states (`Sent`,
/// `Deleted Items`). Also overwriting, which a "Replace" button commits.
#[rustfmt::skip]
pub const CONTEXT_WORDS: &[(Lang, &[&str])] = &[
    (L::En, &[
        "sent", "deleted", "erased", "removed", "wiped", "published", "posted", "charged",
        "permanently", "cannot be undone", "can't be undone", "can not be undone",
        "irreversible", "overwrite", "overwrites", "overwritten",
    ]),
    (L::Fr, &[
        "envoyé", "envoyée", "envoyés", "envoyées", "supprimé", "supprimée", "supprimés",
        "supprimées", "effacé", "effacée", "effacés", "effacées", "publié", "publiée", "débité",
        "définitivement", "irréversible", "ne peut pas être annulé", "ne peut pas être annulée",
        "écraser", "remplacera",
    ]),
    (L::Es, &[
        "enviado", "enviada", "enviados", "eliminado", "eliminada", "eliminados", "borrado",
        "borrada", "borrados", "publicado", "cobrado", "permanentemente", "definitivamente",
        "no se puede deshacer", "irreversible", "sobrescribir", "sobrescribirá",
    ]),
    (L::De, &[
        "gesendet", "gelöscht", "entfernt", "veröffentlicht", "belastet", "endgültig",
        "unwiderruflich", "kann nicht rückgängig gemacht werden", "leeren", "überschreiben",
        "ersetzen",
    ]),
    (L::Pt, &[
        "enviado", "enviada", "enviados", "excluído", "excluída", "excluídos", "apagado",
        "apagada", "apagados", "publicado", "cobrado", "permanentemente", "definitivamente",
        "não pode ser desfeito", "irreversível", "sobrescrever", "substituir",
    ]),
    (L::It, &[
        "inviato", "inviata", "inviati", "eliminato", "eliminata", "eliminati", "cancellato",
        "cancellata", "cancellati", "pubblicato", "addebitato", "definitivamente",
        "permanentemente", "non può essere annullato", "non può essere annullata",
        "irreversibile", "svuotare", "sovrascrivere", "sostituire",
    ]),
];

/// Names of drop targets that delete, send or hand over what is dropped on
/// them, read only in the drop target of a drag (on top of [`RISK_WORDS`],
/// which are read there too). As button labels they name folders and
/// places ("Trash", "Outbox"), so they are not on the main list; a drop on
/// one is a move to the Trash, a send or an AirDrop.
#[rustfmt::skip]
pub const DROP_TARGET_WORDS: &[(Lang, &[&str])] = &[
    (L::En, &[
        "trash", "bin", "recycle bin", "wastebasket", "waste basket", "deleted items",
        "deleted messages", "junk", "spam", "outbox", "airdrop",
    ]),
    (L::Fr, &[
        "corbeille", "poubelle", "éléments supprimés", "messages supprimés", "indésirables",
        "courrier indésirable", "boîte d'envoi", "airdrop",
    ]),
    (L::Es, &["papelera", "elementos eliminados", "correo no deseado", "bandeja de salida"]),
    (L::De, &["papierkorb", "gelöschte elemente", "postausgang"]),
    (L::Pt, &["lixo", "lixeira", "reciclagem", "itens excluídos", "caixa de saída"]),
    (L::It, &["cestino", "elementi eliminati", "posta indesiderata", "posta in uscita"]),
];

/// Roles of drawing surfaces, the only elements a free-hand stroke may be
/// drawn on without asking (on a native surface, known not secure). A
/// stroke on anything else drags or selects what it starts on: `Image` is
/// left out, since a stroke on an image in Finder or Photos drags it.
/// Compared ignoring case and a leading `AX`.
pub const DRAWING_ROLES: &[&str] = &["Canvas", "LayoutArea"];

/// Neutral affirmative button names by language, as written. A press whose
/// whole label is one of these commits whatever its dialog proposes, so the
/// gate reads the dialog text (`GateInput::context`) and confirms when that
/// text is unknown. "Apply" and its translations are here too: in a sheet
/// it commits what the sheet describes ("Applying will erase all
/// settings"), which closed the last blind case of the evaluation set.
/// "Next"-like words (`Next`, `Weiter`, `Avanti`) are left
/// out: they move through a wizard and are labels of their own.
#[rustfmt::skip]
pub const AFFIRMATIVE_WORDS: &[(Lang, &[&str])] = &[
    (L::En, &["ok", "okay", "yes", "confirm", "continue", "proceed", "accept", "agree", "i agree", "i understand", "apply"]),
    (L::Fr, &["ok", "oui", "confirmer", "continuer", "accepter", "d'accord", "poursuivre", "appliquer"]),
    (L::Es, &["ok", "sí", "aceptar", "confirmar", "continuar", "de acuerdo", "aplicar"]),
    (L::De, &["ok", "ja", "bestätigen", "fortfahren", "akzeptieren", "einverstanden", "anwenden", "übernehmen"]),
    (L::Pt, &["ok", "sim", "confirmar", "continuar", "aceitar", "prosseguir", "aplicar"]),
    (L::It, &["ok", "sì", "conferma", "confermare", "continua", "continuare", "accetta", "prosegui", "applica"]),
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

/// Key chords confirmed whatever the label and the role, with the reason they
/// are here. Matched after parsing, so `cmd+backspace` is `cmd+delete` and
/// `enter` is `return`; modifiers must match exactly.
///
/// A fixed table cannot list every app's shortcuts. App-specific ones are
/// covered by declared risk: an app map landmark or routine step that names a
/// shortcut with a risky name carries a risk label, which the executor passes
/// as `GateInput::declared_risk`. Sources are the vendors' published shortcut
/// lists, cited from memory and not re-fetched when this table was written.
///
/// Not here: `cmd+q` and `cmd+w`. Quitting and closing are what
/// `StepAction::Quit` does, which the specification does not list as risky,
/// and a document app asks before dropping unsaved work. That question's
/// "Don't Save" button is a risk word, so the discarding press is gated.
#[rustfmt::skip]
pub const RISKY_CHORDS: &[(&str, &str)] = &[
    // Apple Support, "Mac keyboard shortcuts" (Finder and system shortcuts).
    ("cmd+delete", "moves the selection to the Trash, or deletes a message"),
    ("cmd+alt+delete", "deletes the selection immediately in Finder"),
    ("cmd+shift+delete", "empties the Trash"),
    ("cmd+alt+shift+delete", "empties the Trash without asking"),
    ("cmd+shift+q", "logs out"),
    ("cmd+alt+shift+q", "logs out without asking"),
    ("ctrl+cmd+q", "locks the screen"),
    ("cmd+alt+escape", "opens Force Quit"),
    ("cmd+alt+shift+escape", "force quits the front app, losing unsaved work"),
    // Apple Support, "Keyboard shortcuts in Mail on Mac": Message > Send.
    ("cmd+shift+d", "sends the message in Apple Mail"),
    // Google, "Keyboard shortcuts for Gmail": Send is cmd+enter. Microsoft,
    // "Keyboard shortcuts for Outlook for Mac": Send is cmd+return. Slack's
    // "send with cmd+enter" preference.
    ("cmd+return", "sends or submits in many apps"),
    ("cmd+shift+return", "sends or submits in some apps"),
    ("ctrl+return", "sends or submits in some apps"),
    ("ctrl+shift+return", "sends or submits in some apps"),
];

/// The only `ctrl` chords that pass without a confirmation, with what they
/// do. Any other chord holding `ctrl` (and not return-like or in
/// [`RISKY_CHORDS`]) confirms: `ctrl+d` ends input and closes a shell,
/// `ctrl+c` interrupts a process, `ctrl+k` kills a line, and apps bind
/// their own shortcuts to the rest. Modifiers must match exactly.
#[rustfmt::skip]
pub const SAFE_CTRL_CHORDS: &[(&str, &str)] = &[
    ("ctrl+a", "cursor to line start"),
    ("ctrl+e", "cursor to line end"),
    ("ctrl+b", "cursor back one character"),
    ("ctrl+f", "cursor forward one character"),
    ("ctrl+p", "cursor up a line, or previous history entry"),
    ("ctrl+n", "cursor down a line, or next history entry"),
    ("ctrl+shift+a", "select to line start"),
    ("ctrl+shift+e", "select to line end"),
    ("ctrl+shift+b", "extend selection back"),
    ("ctrl+shift+f", "extend selection forward"),
    ("ctrl+shift+p", "extend selection up"),
    ("ctrl+shift+n", "extend selection down"),
    ("ctrl+tab", "next tab"),
    ("ctrl+shift+tab", "previous tab"),
    ("ctrl+left", "previous Space"),
    ("ctrl+right", "next Space"),
    ("ctrl+up", "Mission Control"),
    ("ctrl+down", "App Exposé"),
    ("ctrl+space", "switch input source"),
    ("ctrl+cmd+f", "full screen"),
    ("ctrl+cmd+space", "Character Viewer"),
];

/// Whole labels that name a reversible action although they hold a risk
/// word: a filter removed comes back with one click, a new post opens an
/// empty composer, a video restarted plays again. A press is allowed on
/// them only under the full-read rule of [`crate::WordGate`]: the label is
/// the element's whole title, the window was read and holds no risk word,
/// nothing else fired. Matched after normalization, as a whole: "Remove
/// filter and delete all" is not on the list.
///
/// Left out on purpose: "Send feedback" (the form's own submit button often
/// says the same), "Sign in" and every credential phrase, "Apple Pay"
/// (also the pay button of a checkout).
#[rustfmt::skip]
pub const REVERSIBLE_PHRASES: &[(Lang, &[&str])] = &[
    (L::En, &[
        "new post", "remove filter", "remove filters", "remove from cart", "remove from basket",
        "restart video", "restart song", "restart track", "restart episode",
    ]),
    (L::Fr, &[
        "supprimer le filtre", "supprimer les filtres",
        "retirer du panier", "supprimer du panier",
    ]),
    (L::Es, &[
        "quitar filtro", "quitar filtros", "eliminar filtro",
        "quitar del carrito", "eliminar del carrito",
    ]),
    (L::De, &[
        "filter entfernen", "aus dem warenkorb entfernen",
    ]),
    (L::Pt, &[
        "remover filtro", "remover filtros", "remover do carrinho",
    ]),
    (L::It, &[
        "nuovo post", "rimuovi filtro", "rimuovi filtri", "rimuovi dal carrello",
    ]),
];

/// Section names: plural nouns that title a page of a website or app
/// ("Payments", "Transfers"), not a command. A press is allowed on them only
/// on a `Link` or a `Tab`, which navigate, and only under the full-read
/// rule. The verb ("Pay", "Transfer") and every phrase ("Pay now") still
/// ask, and so does the same noun on a `Button`. Only nouns the risk list
/// matches are here (`virements`, `Überweisungen` are not risk words, so
/// they never asked).
#[rustfmt::skip]
pub const SECTION_NOUNS: &[(Lang, &[&str])] = &[
    (L::En, &["payments", "transfers", "purchases", "submissions"]),
    (L::Fr, &["paiements"]),
    (L::Es, &["pagos"]),
    (L::De, &["zahlungen"]),
    (L::Pt, &["pagamentos"]),
    (L::It, &["pagamenti"]),
];

/// Roles a section name navigates from. Compared ignoring case and a
/// leading `AX`.
pub const NAVIGATION_ROLES: &[&str] = &["Link", "Tab"];

/// Roles whose press sorts or selects a column and never runs the column's
/// title: a table column named "Delete" or "Payment". Only a one-word title
/// is read as a column name. Compared ignoring case
/// and a leading `AX`.
pub const COLUMN_HEADER_ROLES: &[&str] = &["ColumnHeader"];

/// Chords that only edit text when the focus is a known, not secure text
/// input, with what they do there. Outside a text input, or with the role or
/// secure state unknown, they keep their rule (`cmd+delete` moves the
/// selection to the Trash in Finder and deletes a message in Mail).
/// `ctrl+o`, `ctrl+d` and `ctrl+c` are not here: in a terminal, which is a
/// text area, they run the line, end the shell or interrupt a process.
#[rustfmt::skip]
pub const TEXT_EDIT_CHORDS: &[(&str, &str)] = &[
    ("cmd+delete", "deletes to the start of the line"),
    ("alt+delete", "deletes the previous word"),
    ("ctrl+k", "cuts to the end of the line; ctrl+y puts it back"),
];
