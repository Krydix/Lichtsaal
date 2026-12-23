//! English names for the ISO 639-1 codes the player accepts.
const NAMES: &str = "aa:Afar|ab:Abkhazian|ae:Avestan|af:Afrikaans|ak:Akan|am:Amharic|an:Aragonese|ar:Arabic|as:Assamese|\
av:Avaric|ay:Aymara|az:Azerbaijani|ba:Bashkir|be:Belarusian|bg:Bulgarian|bh:Bihari|bi:Bislama|bm:Bambara|bn:Bengali|\
bo:Tibetan|br:Breton|bs:Bosnian|ca:Catalan|ce:Chechen|ch:Chamorro|co:Corsican|cr:Cree|cs:Czech|cu:Church Slavic|\
cv:Chuvash|cy:Welsh|da:Danish|de:German|dv:Divehi|dz:Dzongkha|ee:Ewe|el:Greek|en:English|eo:Esperanto|es:Spanish|\
et:Estonian|eu:Basque|fa:Persian|ff:Fulah|fi:Finnish|fj:Fijian|fo:Faroese|fr:French|fy:Western Frisian|ga:Irish|\
gd:Scottish Gaelic|gl:Galician|gn:Guarani|gu:Gujarati|gv:Manx|ha:Hausa|he:Hebrew|hi:Hindi|ho:Hiri Motu|hr:Croatian|\
ht:Haitian Creole|hu:Hungarian|hy:Armenian|hz:Herero|ia:Interlingua|id:Indonesian|ie:Interlingue|ig:Igbo|\
ii:Sichuan Yi|ik:Inupiaq|io:Ido|is:Icelandic|it:Italian|iu:Inuktitut|ja:Japanese|jv:Javanese|ka:Georgian|kg:Kongo|\
ki:Kikuyu|kj:Kuanyama|kk:Kazakh|kl:Kalaallisut|km:Khmer|kn:Kannada|ko:Korean|kr:Kanuri|ks:Kashmiri|ku:Kurdish|\
kv:Komi|kw:Cornish|ky:Kyrgyz|la:Latin|lb:Luxembourgish|lg:Ganda|li:Limburgish|ln:Lingala|lo:Lao|lt:Lithuanian|\
lu:Luba-Katanga|lv:Latvian|mg:Malagasy|mh:Marshallese|mi:Māori|mk:Macedonian|ml:Malayalam|mn:Mongolian|mr:Marathi|\
ms:Malay|mt:Maltese|my:Burmese|na:Nauru|nb:Norwegian Bokmål|nd:North Ndebele|ne:Nepali|ng:Ndonga|nl:Dutch|\
nn:Norwegian Nynorsk|no:Norwegian|nr:South Ndebele|nv:Navajo|ny:Nyanja|oc:Occitan|oj:Ojibwa|om:Oromo|or:Odia|\
os:Ossetic|pa:Punjabi|pi:Pali|pl:Polish|ps:Pashto|pt:Portuguese|qu:Quechua|rm:Romansh|rn:Rundi|ro:Romanian|\
ru:Russian|rw:Kinyarwanda|sa:Sanskrit|sc:Sardinian|sd:Sindhi|se:Northern Sami|sg:Sango|si:Sinhala|sk:Slovak|\
sl:Slovenian|sm:Samoan|sn:Shona|so:Somali|sq:Albanian|sr:Serbian|ss:Swati|st:Southern Sotho|su:Sundanese|\
sv:Swedish|sw:Swahili|ta:Tamil|te:Telugu|tg:Tajik|th:Thai|ti:Tigrinya|tk:Turkmen|tl:Filipino|tn:Tswana|to:Tongan|\
tr:Turkish|ts:Tsonga|tt:Tatar|tw:Twi|ty:Tahitian|ug:Uyghur|uk:Ukrainian|ur:Urdu|uz:Uzbek|ve:Venda|vi:Vietnamese|\
vo:Volapük|wa:Walloon|wo:Wolof|xh:Xhosa|yi:Yiddish|yo:Yoruba|za:Zhuang|zh:Chinese|zu:Zulu";

/// Listed before the alphabet, as they are picked most.
const COMMON: [&str; 6] = ["en", "de", "fr", "es", "it", "ja"];

/// `German` for `de`, and the code itself where there is no name.
pub(super) fn name(code: &str) -> String {
    match code {
        "original" => "Original".to_owned(),
        _ => NAMES
            .split('|')
            .filter_map(|entry| entry.split_once(':'))
            .find(|(known, _)| *known == code)
            .map_or_else(|| code.to_uppercase(), |(_, name)| name.to_owned()),
    }
}

/// Codes with their names: the common ones first, then by name.
pub(super) fn sorted<'a>(codes: impl Iterator<Item = &'a str>) -> Vec<(&'a str, String)> {
    let mut all: Vec<_> = codes.map(|code| (code, name(code))).collect();
    all.sort_by_cached_key(|(code, name)| {
        (COMMON.iter().position(|c| c == code).unwrap_or(COMMON.len()), name.clone())
    });
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_languages_lead_and_the_rest_follow_by_name() {
        let codes = ["zu", "ja", "nl", "en", "cs", "xx"];
        let names: Vec<_> = sorted(codes.into_iter()).into_iter().map(|(_, name)| name).collect();
        assert_eq!(names, ["English", "Japanese", "Czech", "Dutch", "XX", "Zulu"]);
        assert_eq!(name("original"), "Original");
    }
}
