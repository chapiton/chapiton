//! The words that say how a release was made, and not which book it is. All of
//! them are written as `text::fold` gives them, and "&" stands for "and".

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sense {
    /// Says nothing that matters here.
    Plain,
    Audio,
    M4b,
    /// The name of a reader follows.
    ReadBy,
    /// The name of a language.
    Language,
    /// Several volumes at once.
    Pack,
    /// One of the discs of a book.
    Disc,
    Abridged,
    /// Played by several actors.
    Dramatized,
    /// Read by a machine.
    Machine,
    /// It is a word of a title, unless it is alone between two marks.
    Label,
    /// The same, but it is a doubt when the book has another one.
    Genre,
    Ebook,
    Comic,
    Film,
    Music,
}

use Sense::*;

/// What some words mean, and the languages that use them. For the names of the
/// languages, it is the one that they name.
type Entry = (Sense, &'static str, &'static [&'static str]);

pub fn has_sense(words: &str, wanted: Sense) -> bool {
    DICTIONARY.iter().any(|(sense, _, entries)| *sense == wanted && entries.contains(&words))
}

pub const DICTIONARY: &[Entry] = &[
    (
        Plain,
        "",
        &[
            "audible",
            "cbr",
            "cdrip",
            "cds",
            "chapters",
            "chapterized",
            "hq",
            "itunes",
            "kbps",
            "librivox",
            "mono",
            "rar",
            "retail",
            "stereo",
            "torrent",
            "v0",
            "vbr",
            // Prowlarr itself adds it to some titles.
            "vip",
            "zip",
        ],
    ),
    (
        Plain,
        "en",
        &[
            "a novel",
            "complete & unabridged",
            "complete unabridged",
            "narrated by the author",
            "non abridged",
            "read by the author",
            "un abridged",
            "unabridged",
            "unabridged edition",
            "with chapters",
        ],
    ),
    (
        Plain,
        "fr",
        &[
            "avec chapitres",
            "chapitres",
            "lecture integrale",
            "lu par l auteur",
            "lu par l auteure",
            "lu par l autrice",
            "non abrege",
            "non abregee",
            "texte complet",
            "texte integral",
            "un roman",
            "version integrale",
            "version non abregee",
        ],
    ),
    (Plain, "de", &["ungekurzt", "ungekuerzt", "ungekurzte lesung"]),
    (Label, "", &["cd"]),
    // Nearly every book is one, so they do not speak against another genre.
    (Label, "", &["fiction", "roman"]),
    (Label, "en", &["novel"]),
    (
        Genre,
        "",
        &[
            "dark fantasy",
            "fantasy",
            "heroic fantasy",
            "romance",
            "sci fi",
            "science fiction",
            "scifi",
            "sf",
            "thriller",
        ],
    ),
    (
        Genre,
        "en",
        &["autobiography", "biography", "crime", "historical fiction", "horror", "mystery"],
    ),
    (
        Genre,
        "fr",
        &[
            "autobiographie",
            "biographie",
            "fantastique",
            "horreur",
            "jeunesse",
            "polar",
            "policier",
            "roman historique",
            "roman policier",
        ],
    ),
    (
        Audio,
        "",
        &[
            "aac",
            "aax",
            "aaxc",
            "audio",
            "audio book",
            "audio books",
            "audio cd",
            "audiobook",
            "audiobooks",
            "cd audio",
            "cd mp3",
            "flac",
            "m4a",
            "mp3",
            "mp3 cd",
            "ogg",
            "opus",
            "wav",
            "web mp3",
            "wma",
        ],
    ),
    (
        Audio,
        "fr",
        &[
            "audio livre",
            "audio livres",
            "audiolivre",
            "audiolivres",
            "livre audio complet",
            "livre audio",
            "livre lu",
            "livres audio",
        ],
    ),
    (Audio, "de", &["horbuch", "hoerbuch", "horbucher"]),
    (Audio, "es it pt", &["audiolibro", "audiolibros", "audiolibri", "audiolivro"]),
    (Audio, "nl", &["luisterboek"]),
    (Audio, "sv da no", &["ljudbok", "lydbog", "lydbok"]),
    (M4b, "", &["m4b", "web m4b"]),
    (ReadBy, "", &["narr"]),
    (ReadBy, "en", &["narrated by", "narrator", "performed by", "read by"]),
    (ReadBy, "fr", &["lu par", "lue par", "narrateur", "narratrice", "narre par", "raconte par"]),
    (ReadBy, "de", &["gelesen von", "sprecher"]),
    (ReadBy, "es it pt", &["leido por", "letto da", "narrado por"]),
    (
        Pack,
        "",
        &[
            "anthologie",
            "anthology",
            "collection",
            "complet",
            "complete",
            "duologie",
            "duology",
            "omnibus",
            "pack",
            "pentalogie",
            "tetralogie",
            "tetralogy",
            "trilogie",
            "trilogy",
            "volumes",
            "vols",
        ],
    ),
    (Pack, "en", &["books", "box set", "boxed set", "boxset", "bundle", "novels", "works"]),
    (Pack, "fr", &["coffret", "integral", "integrale", "integrales", "livres", "romans", "tomes"]),
    (Abridged, "en", &["abridged", "condensed", "excerpt", "sample"]),
    (
        Abridged,
        "fr",
        &["abrege", "abregee", "extrait", "extraits", "version abregee", "version courte"],
    ),
    (Abridged, "de", &["gekurzt", "gekuerzt"]),
    // Some of them are the names of those who play.
    (
        Dramatized,
        "",
        &[
            "audio drama",
            "audiodrama",
            "bbc",
            "cast",
            "dramatisation",
            "dramatised",
            "dramatization",
            "dramatized",
            "france culture",
            "france inter",
            "fullcast",
            "graphic audio",
            "graphicaudio",
            "hoerspiel",
            "horspiel",
            "radio",
            "radio france",
            "radiophonique",
            "soundbooth",
        ],
    ),
    (
        Machine,
        "",
        &[
            "ai",
            "ia",
            "synthese vocale",
            "synthetic voice",
            "text to speech",
            "tts",
            "virtual voice",
            "voix artificielle",
            "voix de synthese",
            "voix synthetique",
        ],
    ),
    (
        Ebook,
        "",
        &[
            "azw",
            "azw3",
            "djvu",
            "e book",
            "e books",
            "ebook",
            "ebooks",
            "epub",
            "kindle",
            "livre numerique",
            "livres numeriques",
            "mobi",
            "pdf",
        ],
    ),
    (
        Comic,
        "",
        &[
            "bande dessinee",
            "bandes dessinees",
            "bd",
            "cbz",
            "comic",
            "comics",
            "graphic novel",
            "manga",
            "roman graphique",
            "scantrad",
            "webtoon",
        ],
    ),
    (
        Film,
        "",
        &[
            "1080i",
            "1080p",
            "2160p",
            "480p",
            "4k",
            "576p",
            "720p",
            "ac3",
            "avi",
            "bdrip",
            "blu ray",
            "bluray",
            "brrip",
            "divx",
            "dts",
            "dvd",
            "dvdrip",
            "dvdscr",
            "eac3",
            "film",
            "h 264",
            "h 265",
            "h264",
            "h265",
            "hdlight",
            "hdr",
            "hdrip",
            "hdtv",
            "hevc",
            "mkv",
            "movie",
            "mp4",
            "remux",
            "subfrench",
            "telefilm",
            "uhd",
            "vost",
            "vostfr",
            "web dl",
            "webdl",
            "webrip",
            "x 264",
            "x 265",
            "x264",
            "x265",
            "xvid",
        ],
    ),
    (
        Music,
        "",
        &[
            "24bit",
            "album",
            "bande originale",
            "concert",
            "discographie",
            "discography",
            "original motion picture",
            "original score",
            "ost",
            "soundtrack",
            "vinyl",
        ],
    ),
    // Several at once.
    (Language, "?", &["bilingual", "bilingue", "multi", "multilangue", "multilingual", "vo"]),
    (Language, "ar", &["arabe", "arabic"]),
    (Language, "ca", &["catala", "catalan"]),
    (Language, "cs", &["cesky", "czech", "tcheque"]),
    (Language, "da", &["danish", "danois", "dansk"]),
    (Language, "de", &["allemand", "allemande", "deu", "deutsch", "german"]),
    (Language, "el", &["grec", "greek"]),
    (Language, "en", &["anglais", "anglaise", "eng", "english"]),
    (
        Language,
        "es",
        &["castellano", "castilian", "espagnol", "espagnole", "espanol", "latino", "spanish"],
    ),
    (Language, "fi", &["finnish", "finnois", "suomi"]),
    (
        Language,
        "fr",
        &[
            "fr",
            "fra",
            "edition francaise",
            "francais",
            "fre",
            "french",
            "truefrench",
            "version francaise",
            "vf",
            "vff",
            "vfi",
            "vfq",
        ],
    ),
    (Language, "he", &["hebreu", "hebrew"]),
    (Language, "hi", &["hindi"]),
    (Language, "hu", &["hongrois", "hungarian", "magyar"]),
    (Language, "it", &["ita", "italian", "italiano", "italien", "italienne"]),
    (Language, "ja", &["japanese", "japonais", "japonaise"]),
    (Language, "ko", &["coreen", "korean"]),
    (Language, "nl", &["dutch", "neerlandais", "nederlands"]),
    (Language, "no", &["norsk", "norvegien", "norwegian"]),
    (Language, "pl", &["polish", "polonais", "polski"]),
    (Language, "pt", &["portugais", "portugaise", "portugues", "portuguese"]),
    (Language, "ru", &["rus", "russe", "russian"]),
    (Language, "sv", &["suedois", "svenska", "swedish"]),
    (Language, "tr", &["turc", "turkce", "turkish"]),
    (Language, "zh", &["chinese", "chinois", "mandarin"]),
];

/// These are also small words, or initials: they name a language only when they
/// are in capitals in a title that is not.
pub const CODES: [&str; 11] = ["en", "de", "es", "it", "nl", "pt", "pl", "ru", "sv", "da", "no"];

/// Around the name of a language: "version française", "in English".
pub const AROUND_LANGUAGES: [&str; 6] = ["edition", "en", "in", "language", "langue", "version"];

/// Between a title and its author.
pub const BY: [(&str, &str); 9] = [
    ("by", "en"),
    ("par", "fr"),
    ("von", "de"),
    ("por", "es pt"),
    ("de", ""),
    ("d", ""),
    ("di", ""),
    ("author", ""),
    ("auteur", ""),
];

pub const ARTICLES: [&str; 16] = [
    "the", "a", "an", "le", "la", "les", "l", "un", "une", "der", "die", "das", "el", "los", "las",
    "il",
];

/// They go with the name of a series, and are not a part of it.
pub const SERIES: [&str; 13] = [
    "chronicles",
    "chroniques",
    "cycle",
    "duologie",
    "duology",
    "pentalogie",
    "saga",
    "serie",
    "series",
    "tetralogie",
    "tetralogy",
    "trilogie",
    "trilogy",
];
pub const JOINERS: [&str; 5] = ["de", "du", "des", "d", "of"];
/// With the articles and the joiners, between the name of a series and the rest
/// of a title: "Zoé Marin à l'école", "Zoé Marin et la nuit".
pub const LINKS: [&str; 3] = ["&", "au", "aux"];

/// Before the number of a volume, with the language that writes it so.
pub const VOLUMES: [(&str, &str); 14] = [
    ("tome", "fr"),
    ("livre", "fr"),
    ("t", ""),
    ("volume", ""),
    ("vol", ""),
    ("book", "en"),
    ("bk", "en"),
    ("band", "de"),
    ("buch", "de"),
    ("libro", "es it"),
    ("#", ""),
    ("n", ""),
    ("no", ""),
    ("numero", ""),
];
/// Before the number of a piece of a book.
pub const PARTS: [(&str, &str); 6] = [
    ("part", "en"),
    ("pt", ""),
    ("partie", "fr"),
    ("teil", "de"),
    ("parte", "es it pt"),
    ("deel", "nl"),
];

/// Before the number of a disc.
pub const DISCS: [(&str, &str); 4] = [("cd", ""), ("disc", "en"), ("disk", "en"), ("disque", "fr")];

/// Numbers in letters. The rank in the list is the number, less one.
pub const LETTERS: [&[&str]; 3] = [
    &[
        "i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x", "xi", "xii", "xiii", "xiv",
        "xv", "xvi", "xvii", "xviii", "xix", "xx",
    ],
    &["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"],
    &["un", "deux", "trois", "quatre", "cinq", "six", "sept", "huit", "neuf", "dix"],
];

/// After how many of them there are: "7 livres audio".
pub const SEVERAL: [&str; 3] = ["audiobooks", "audiolivres", "livres"];

/// "1 of 5".
pub const OF: [&str; 4] = ["of", "sur", "von", "de"];
/// "1 to 5".
pub const TO: [&str; 6] = ["a", "au", "bis", "through", "to", "&"];

pub const BITRATES: [&str; 6] = ["kbps", "kbit", "kbits", "kbs", "kb", "k"];
/// After a number, in how long a book lasts.
pub const HOURS: [&str; 7] = ["h", "hr", "hrs", "hour", "hours", "heure", "heures"];
pub const MINUTES: [&str; 5] = ["m", "min", "mins", "mn", "minutes"];
/// After a number, as in "350 MB" or "10 CD".
pub const UNITS: [&str; 14] = [
    "khz",
    "hz",
    "mb",
    "mo",
    "gb",
    "go",
    "mib",
    "gib",
    "cd",
    "cds",
    "discs",
    "disques",
    "chapters",
    "chapitres",
];
/// Bitrates that are often written without their unit, next to the format.
pub const USUAL_BITRATES: [&str; 10] =
    ["32", "48", "56", "64", "80", "96", "128", "192", "256", "320"];
pub const FORMATS: [&str; 8] = ["mp3", "m4b", "m4a", "aac", "ogg", "opus", "cbr", "vbr"];

/// Small words that no English title holds. What does not say its language is
/// in English, unless one of these shows that it is not.
pub const NOT_ENGLISH: [&str; 34] = [
    "au", "aux", "avec", "chez", "comme", "dans", "das", "de", "del", "della", "der", "des", "du",
    "ein", "eine", "el", "elle", "et", "gli", "il", "je", "l", "la", "le", "les", "mais", "nous",
    "ou", "pas", "que", "qui", "sous", "sur", "un",
];
/// Small words that only English titles hold.
pub const ENGLISH: [&str; 14] = [
    "the", "of", "and", "my", "with", "from", "his", "her", "this", "that", "who", "when", "how",
    "you",
];
