//! Minimal canonical composition for Latin base letters + common combining diacritics.
//! Cells store a single `char`, so "e" + U+0301 is folded into the precomposed "é" when one exists.

pub fn compose(base: char, mark: char) -> Option<char> {
    // (mark, [(base, composed)...])
    const GRAVE: &[(char, char)] = &[
        ('A','À'),('E','È'),('I','Ì'),('O','Ò'),('U','Ù'),
        ('a','à'),('e','è'),('i','ì'),('o','ò'),('u','ù'),
    ];
    const ACUTE: &[(char, char)] = &[
        ('A','Á'),('E','É'),('I','Í'),('O','Ó'),('U','Ú'),('Y','Ý'),
        ('a','á'),('e','é'),('i','í'),('o','ó'),('u','ú'),('y','ý'),
        ('C','Ć'),('c','ć'),('N','Ń'),('n','ń'),('S','Ś'),('s','ś'),('Z','Ź'),('z','ź'),
    ];
    const CIRCUMFLEX: &[(char, char)] = &[
        ('A','Â'),('E','Ê'),('I','Î'),('O','Ô'),('U','Û'),
        ('a','â'),('e','ê'),('i','î'),('o','ô'),('u','û'),
    ];
    const TILDE: &[(char, char)] = &[
        ('A','Ã'),('N','Ñ'),('O','Õ'),('a','ã'),('n','ñ'),('o','õ'),
    ];
    const DIAERESIS: &[(char, char)] = &[
        ('A','Ä'),('E','Ë'),('I','Ï'),('O','Ö'),('U','Ü'),
        ('a','ä'),('e','ë'),('i','ï'),('o','ö'),('u','ü'),('y','ÿ'),
    ];
    const CEDILLA: &[(char, char)] = &[('C','Ç'),('c','ç')];
    const CARON: &[(char, char)] = &[
        ('C','Č'),('c','č'),('S','Š'),('s','š'),('Z','Ž'),('z','ž'),('E','Ě'),('e','ě'),('R','Ř'),('r','ř'),
    ];
    let table = match mark {
        '\u{0300}' => GRAVE,
        '\u{0301}' => ACUTE,
        '\u{0302}' => CIRCUMFLEX,
        '\u{0303}' => TILDE,
        '\u{0308}' => DIAERESIS,
        '\u{0327}' => CEDILLA,
        '\u{030C}' => CARON,
        _ => return None,
    };
    table.iter().find(|(b, _)| *b == base).map(|(_, c)| *c)
}
