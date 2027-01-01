//! Some engines name a language by its English name and others by its code. A transcript has the
//! code, so that those who read it need to know only one of them.

/// The languages that Whisper's models know.
const NAMES: &str = "af afrikaans,am amharic,ar arabic,as assamese,az azerbaijani,ba bashkir,\
    be belarusian,bg bulgarian,bn bengali,bo tibetan,br breton,bs bosnian,ca catalan,cs czech,\
    cy welsh,da danish,de german,el greek,en english,es spanish,et estonian,eu basque,fa persian,\
    fi finnish,fo faroese,fr french,gl galician,gu gujarati,ha hausa,haw hawaiian,he hebrew,\
    hi hindi,hr croatian,ht haitian creole,hu hungarian,hy armenian,id indonesian,is icelandic,\
    it italian,ja japanese,jv javanese,ka georgian,kk kazakh,km khmer,kn kannada,ko korean,\
    la latin,lb luxembourgish,ln lingala,lo lao,lt lithuanian,lv latvian,mg malagasy,mi maori,\
    mk macedonian,ml malayalam,mn mongolian,mr marathi,ms malay,mt maltese,my myanmar,ne nepali,\
    nl dutch,nn nynorsk,no norwegian,oc occitan,pa punjabi,pl polish,ps pashto,pt portuguese,\
    ro romanian,ru russian,sa sanskrit,sd sindhi,si sinhala,sk slovak,sl slovenian,sn shona,\
    so somali,sq albanian,sr serbian,su sundanese,sv swedish,sw swahili,ta tamil,te telugu,\
    tg tajik,th thai,tk turkmen,tl tagalog,tr turkish,tt tatar,uk ukrainian,ur urdu,uz uzbek,\
    vi vietnamese,yi yiddish,yo yoruba,yue cantonese,zh chinese";

/// The code of the language that an engine calls `said`. `None`: it says nothing that anybody
/// could look up.
pub fn code(said: &str) -> Option<String> {
    let said = said.trim().to_lowercase();
    let named = NAMES.split(',').filter_map(|both| both.split_once(' '));
    if let Some((code, _)) = named.into_iter().find(|(_, name)| *name == said) {
        return Some(code.to_string());
    }
    // `en-GB` is English, and these models have a code of their own for Javanese.
    let code = said.split(['-', '_']).next().unwrap_or_default();
    match code {
        "jw" => Some("jv".to_string()),
        _ if matches!(code.len(), 2 | 3) && code.chars().all(|sign| sign.is_ascii_lowercase()) => {
            Some(code.to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_has_its_code_whatever_the_engine_calls_it() {
        for (said, is) in [
            ("english", "en"),
            ("Norwegian", "no"),
            ("haitian creole", "ht"),
            ("en", "en"),
            ("pt-BR", "pt"),
            ("jw", "jv"),
            ("yue", "yue"),
        ] {
            assert_eq!(code(said).as_deref(), Some(is), "{said}");
        }
        for said in ["", "unknown", "?", "Klingon"] {
            assert_eq!(code(said), None, "{said}");
        }
    }
}
