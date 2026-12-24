//! What a failed request says to the person: the computer's own sentence when
//! it sent one, and otherwise a plain sentence for the kind of failure. The
//! status number and the transport's words go to the log, never to a page.

use crate::{endpoint::refusal_code, tr, ui_text::is_sentence};

// i18n-screen: errors

/// The words for a failed request. `message` is the computer's reason or the
/// transport's error, `status` the HTTP status, 0 when nothing answered.
pub fn plain(message: &str, status: u16) -> String {
    let said = refusal_code(message)
        .and_then(|code| message.strip_suffix(&format!(" [{code}]")))
        .unwrap_or(message)
        .trim();
    let answered = !(200..300).contains(&status);
    if answered && is_sentence(said) && !said.contains("://") {
        return said.to_owned();
    }
    match status {
        // i18n: error on any page: nothing answered, the network or the computer is away
        0 => tr!("No connection to the computer. Check the network and try again."),
        // i18n: error on any page: the computer's answer was damaged on the way
        200..300 => tr!("The computer’s answer could not be read. Try again."),
        // i18n: error on any page: the computer refused what was entered or chosen
        400 | 422 => tr!("The computer did not accept this. Check it and try again."),
        // i18n: error on any page: this device's sign-in is no longer valid
        401 => tr!("Sign in to this computer again."),
        // i18n: error on any page: the computer refused because this device has fewer rights
        403 => tr!("This device is not allowed to do that."),
        // i18n: error on any page: what was asked for does not exist any more
        404 | 410 => tr!("The computer could not find this. It may have been deleted."),
        // i18n: error on any page: the computer did not answer in time
        408 | 504 => tr!("The computer took too long to answer. Try again."),
        // i18n: error on any page: the computer holds something newer, or something else is under way
        409 => tr!("The computer could not do this right now. Refresh and try again."),
        // i18n: error on any page: something else is using it just now
        423 | 425 | 429 => tr!("The computer is busy with this. Try again in a moment."),
        // i18n: error on any page: the file or text sent is larger than allowed
        413 => tr!("This is too large to send."),
        // i18n: error on any page: the computer failed while doing it
        500.. => tr!("The computer had a problem. Try again."),
        // i18n: error on any page: the computer refused and gave no reason a reader can use
        _ => tr!("The computer could not do this. Try again."),
    }
}

/// The words for a list that did not come. `detail` is what `plain` said. A
/// list is not a thing that can have been deleted.
pub fn list(detail: &str, status: u16) -> String {
    match status {
        // i18n: any page with a list, it could not be loaded; a "Try again" button follows
        404 | 410 => tr!("This list couldn’t be loaded."),
        _ => detail.to_owned(),
    }
}

/// The words for a pairing code the computer refused; `plain` for the rest.
pub fn pairing(message: &str, status: u16) -> String {
    match status {
        // i18n: Connection, the pairing code someone typed or scanned was refused by the computer
        400 | 401 | 403 | 404 | 410 => tr!("This pairing code has expired or was used already. Get a new code and try again."),
        _ => plain(message, status),
    }
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn a_failure_never_shows_a_code_or_an_address() {
        for (message, status) in [
            ("HTTP 404 Not Found", 404),
            ("404 Not Found", 404),
            ("503 Service Unavailable", 503),
            ("413 Payload Too Large", 413),
            ("not found", 404),
            ("Gateway Timeout", 504),
            ("contact is busy", 409),
            ("error sending request for url (http://127.0.0.1:7699/artifacts?limit=100)", 0),
            ("Invalid JSON response: expected value at line 1", 200),
            ("Invalid JSON response: http://computer/a", 500),
            ("Missing turn_id", 400),
        ] {
            let shown = plain(message, status);
            assert!(!shown.contains(message) && shown.ends_with('.'), "{message}: {shown}");
            assert!(!shown.contains(char::is_numeric), "{shown}");
        }
    }

    #[test]
    fn a_missing_list_is_not_said_to_be_deleted() {
        for status in [404, 410] {
            assert_eq!(super::list(&plain("", status), status), "This list couldn’t be loaded.");
        }
        assert_eq!(super::list(&plain("", 504), 504), plain("", 504));
    }

    #[test]
    fn the_computer_s_own_sentence_is_kept_without_its_code() {
        assert_eq!(plain("The question has changed. [version_mismatch]", 409), "The question has changed.");
        assert_eq!(plain("The computer did not answer within 8 s", 0), "The computer did not answer within 8 s");
        assert_eq!(plain("Choose a folder inside your home folder.", 400), "Choose a folder inside your home folder.");
    }
}
