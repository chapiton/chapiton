//! Which release is taken for a book. Every title and every name is invented.

use std::time::{Duration, Instant};

use chapiton::{
    metadata::{Metadata, Volume},
    requests::{
        Wanted,
        choose::{Ranked, Verdict, Verdict::*, rank},
    },
    services::{Link, Place, prowlarr::Release},
};

const HOUR: i64 = 3_600_000;

/// `series` is like "Les Royaumes#1", and "|" is between two names.
fn book(language: &str, title: &str, authors: &str, series: &str) -> Wanted {
    let list = |names: &str| -> Vec<String> {
        names.split('|').filter(|name| !name.is_empty()).map(str::to_owned).collect()
    };
    let volume = |name: String| {
        let (name, number) = name.split_once('#').unwrap_or((&name, ""));
        Volume { name: name.to_owned(), number: number.to_owned() }
    };
    let metadata = Metadata {
        title: title.to_owned(),
        authors: list(authors),
        narrators: vec!["Paul Morel".to_owned()],
        series: list(series).into_iter().map(volume).collect(),
        publisher: "Voix Claire".to_owned(),
        language: language.to_owned(),
        asin: Some("B0SALT0001".to_owned()),
        ..Metadata::default()
    };
    Wanted { metadata, duration_ms: 10 * HOUR }
}

fn nights() -> Wanted {
    book("fr", "Les Nuits de sel", "Anne Durand", "Les Royaumes#1")
}

/// The first volume has the name of the series.
fn ash() -> Wanted {
    book("fr", "Cendre", "Hugo Marchal", "Cendre#1")
}

fn road() -> Wanted {
    let mut road = book("en", "The Salt Road", "Ada B. Fields", "Tides#1");
    road.metadata.subtitle = "Tides, Book 1".to_owned();
    road
}

/// 64 kbit/s for ten hours.
fn release(title: &str) -> Release {
    Release {
        key: title.to_owned(),
        title: title.to_owned(),
        size: 288_000_000,
        indexer: "Site 1".to_owned(),
        indexer_id: 1,
        site_language: String::new(),
        private: false,
        freeleech: false,
        seeders: Some(3),
        age_days: 12,
        info_hash: None,
        link: Link { private: false, place: Place::Magnet(String::new()) },
    }
}

fn judge(book: &Wanted, release: Release) -> Ranked {
    rank(book, vec![release]).remove(0)
}

fn verdict(book: &Wanted, title: &str) -> Verdict {
    judge(book, release(title)).verdict
}

/// Each line is a title, its verdict, and a reason that must be given for it.
fn check(book: &Wanted, titles: &[(&str, Verdict, &str)]) {
    let mut mistakes = Vec::new();
    for (title, verdict, reason) in titles {
        let ranked = judge(book, release(title));
        let is_said = reason.is_empty() || ranked.reasons.contains(reason);
        if ranked.verdict != *verdict || !is_said {
            mistakes.push(format!(
                "{title}: {:?} {:?}, not {verdict:?} {reason}",
                ranked.verdict, ranked.reasons
            ));
        }
    }
    let name = &book.metadata.title;
    assert!(mistakes.is_empty(), "for {name}:\n{}", mistakes.join("\n"));
}

#[test]
fn french_titles() {
    check(
        &nights(),
        &[
            ("Anne Durand - Les Nuits de sel", Good, ""),
            ("Anne Durand - Les Nuits de sel [MP3 64kbps]", Good, ""),
            ("Anne.Durand.Les.Nuits.De.Sel.2019.FRENCH.AUDiOBOOK.MP3.64kbps-NOTAG", Good, ""),
            ("Les_Nuits_de_sel_-_Anne_Durand_-_M4B", Good, "m4b"),
            ("[Livre audio] DURAND Anne - Les nuits de sel (2019) [VF]", Good, ""),
            ("Durand, Anne - Nuits de sel (Les) - texte intégral", Good, ""),
            ("Les Royaumes T01 - Les Nuits de sel - Anne Durand", Good, ""),
            ("Les Royaumes, tome 1 : Les Nuits de sel (A. Durand)", Good, ""),
            ("Anne Durand - [Les Royaumes 01] - Les Nuits de sel", Good, ""),
            ("Anne Durand - La saga des Royaumes, livre I - Les Nuits de sel", Good, ""),
            ("Les Nuits de sel d'Anne Durand, lu par Paul Morel", Good, "wanted_narrator"),
            ("Anne Durand - Les Nuits de sel (lu par Zoé Petit) 9h55", Good, "other_narrator"),
            // Another reader takes longer, but nothing tells it from another book.
            ("Anne Durand - Les Nuits de sel (lu par Zoé Petit) 12h30", Doubtful, "other_duration"),
            ("Anne Durand - Les Nuits de sel - 10 CD - MP3 128 - 350 Mo", Good, ""),
            ("Anne Durand - Les Nuits de sel [B0SALT0001] Voix Claire", Good, ""),
            ("Anne Durand - Les Nuits de sel (version française)", Good, ""),
            ("Anne Durand - Les Nuits de sel (1998) [2019]", Good, ""),
            ("Anne Durand - Les Nuits de sel [Policier] (web mp3)", Good, ""),
            ("Anne Durand - Les Nuits de sel - Science-Fiction - CD", Good, ""),
            ("Anne Durand - Les Nuits de sel (éditions Voix Claire)", Good, ""),
            ("Anne Durand - Les Nuits de sel [CD audio] Voix Claire Éditions", Good, ""),
            ("Anne Durand - Les Nuits de sel - narr. Paul Morel", Good, "wanted_narrator"),
            // Another book of the same author.
            ("Anne Durand - Les Nuits", Wrong, "other_title"),
            ("Anne Durand - Les Nuits de sel et de cendre", Wrong, "other_title"),
            ("Anne Durand - Après les Nuits de sel", Wrong, "other_title"),
            ("Anne Durand - Les Nuits de sel française", Wrong, "other_title"),
            ("Anne Durand - Les Nuits de sel 1939-1949", Wrong, "other_title"),
            ("Anne Durand - Les Nuits de sel (1939 - 1949)", Doubtful, "unknown_words"),
            ("Anne Durand - Les Nuits de sel : l'exil", Doubtful, "unknown_words"),
            // A genre explains nothing when it is a part of a name.
            ("Anne Durand - Les Nuits de sel policier", Wrong, "other_title"),
            ("Anne Durand - Les Nuits de sel - Policier normand", Doubtful, "unknown_words"),
            ("Anne Durand - Les Nuits de sel [MP3] 10.05.12", Doubtful, "unknown_words"),
            ("Anne Durand - Les Nuits de sel (éditions Sonores)", Doubtful, "unknown_words"),
            // The title is also there alone.
            ("Anne Durand - Cycle des Nuits de sel - Les Nuits de sel", Doubtful, "unknown_words"),
            ("Anne Durand - French Nuits de sel - Les Nuits de sel", Doubtful, "unknown_words"),
            ("Anne Durand - Contes - Les Nuits de sel", Doubtful, "unknown_words"),
            ("Anne Durand lu par Paul Retour aux Nuits de sel", Wrong, "other_title"),
            ("Anne Durand lu par Retour aux Nuits de sel", Wrong, "other_title"),
            ("Résumé de Les Nuits de sel - Anne Durand", Wrong, "other_title"),
            // Another volume.
            ("Les Royaumes T02 - Le Jour de sel - Anne Durand", Wrong, "other_title"),
            ("Les Royaumes T10 - Les Nuits de sel - Anne Durand", Wrong, "other_volume"),
            ("Les Royaumes T11 - Anne Durand", Wrong, "other_volume"),
            ("Anne Durand - Les Royaumes tome 1", Doubtful, "title_missing"),
            ("Anne Durand - Les Royaumes tome 1 - Le Jour de sel", Wrong, "other_title"),
            ("Anne Durand - Les Royaumes", Wrong, "other_title"),
            // Several volumes.
            ("Anne Durand - Les Royaumes - Intégrale", Doubtful, "pack"),
            ("Anne Durand - Les Royaumes T01 à T05", Doubtful, "pack"),
            ("Anne Durand - Les Royaumes (5 tomes)", Doubtful, "pack"),
            ("Anne Durand - Les Royaumes, 5 livres audio", Doubtful, "pack"),
            ("Anne Durand - Les Royaumes, tomes 2 à 5", Wrong, "other_volume"),
            ("Anne Durand - Les Nuits de sel T1+T2", Doubtful, "pack"),
            // Another author, or nobody.
            ("Les Nuits de sel - Paul Petit", Wrong, "other_author"),
            ("Paul Durand - Les Nuits de sel", Wrong, "other_author"),
            ("Durand Paul - Les Nuits de sel", Wrong, "other_author"),
            ("Les Nuits de sel [MP3]", Doubtful, "author_missing"),
            // These words are not a name.
            ("Les Nuits de sel [Inédit]", Doubtful, "author_missing"),
            ("Les Nuits de sel - lecture du soir", Doubtful, "author_missing"),
            // Another thing.
            ("Anne Durand - Les Nuits de sel.epub", Wrong, "ebook"),
            ("Anne Durand - Les Nuits de sel [PDF, MOBI]", Wrong, "ebook"),
            ("Anne Durand - Les Nuits de sel MP3 + EPUB", Doubtful, "with_ebook"),
            ("Anne Durand - Les Nuits de sel (BD)", Wrong, "comic"),
            ("Anne Durand - Les Nuits de sel CBR", Wrong, "comic"),
            ("Anne Durand - Les Nuits de sel MP3 64 kbps CBR", Good, ""),
            ("Les.Nuits.de.sel.2021.FRENCH.1080p.WEB-DL.x264-TEAM", Wrong, "film"),
            ("Les Nuits de sel - Bande originale - FLAC", Wrong, "music"),
            ("Anne Durand - Les Nuits de sel (version abrégée)", Doubtful, "abridged"),
            ("Anne Durand - Les Nuits de sel - extrait", Doubtful, "abridged"),
            ("Anne Durand - Les Nuits de sel - CD 1", Doubtful, "maybe_incomplete"),
            ("Anne Durand - Les Nuits de sel CD1", Doubtful, "maybe_incomplete"),
            ("CD 1 Les Nuits de sel - Anne Durand", Doubtful, "maybe_incomplete"),
            ("Disque 2/8 - Les Nuits de sel - Anne Durand", Doubtful, "maybe_incomplete"),
            ("Anne Durand - Les Nuits de sel (CD1-4)", Doubtful, "maybe_incomplete"),
            ("CD #1 Les Nuits de sel - Anne Durand", Doubtful, "unknown_words"),
            ("Anne Durand - Les Nuits de sel - Chapitres 1 à 12", Doubtful, ""),
            // Another language.
            ("Anne Durand - Les Nuits de sel [ENG]", Wrong, "other_language"),
            ("Anne Durand - Les Nuits de sel [DE]", Wrong, "other_language"),
            ("Anne Durand - Les Nuits de sel [FR-EN]", Doubtful, "maybe_other_language"),
            ("Anne Durand - Les Nuits de sel MULTI", Doubtful, "maybe_other_language"),
            ("Les Nuits de sel by Anne Durand", Doubtful, "maybe_other_language"),
            ("Les Nuits de sel by Anne Durand [FRENCH]", Good, ""),
            ("Anne Durand - Salt Nights", Wrong, "other_title"),
        ],
    );
}

#[test]
fn english_titles() {
    check(
        &road(),
        &[
            ("The Salt Road by Ada B. Fields [ENG / M4B]", Good, "m4b"),
            ("The Salt Road by Ada B. Fields [ENG / M4B] [VIP]", Good, "m4b"),
            ("Ada B Fields - Tides 01 - The Salt Road (Unabridged) 64k", Good, ""),
            ("Ada Fields - The Salt Road", Good, ""),
            ("A.B. Fields - Salt Road, The (Tides, Book One)", Good, ""),
            ("Fields, Ada B. - The Salt Road: Tides, Book 1 [2019, 64 kbps, MP3]", Good, ""),
            ("Ada.B.Fields.The.Salt.Road.RETAIL.AUDIOBOOK.M4B-GhostTeam", Good, "m4b"),
            ("The Salt Road (Tides #1) - Ada Fields - narrated by Paul Morel", Good, ""),
            ("Ada Fields - The Salt Road - Audiobook in English", Good, ""),
            ("Ada Fields - The Salt Road Home", Wrong, "other_title"),
            ("Ada Fields - The Salt Roads", Wrong, "other_title"),
            ("Ada Fields - The English Salt Road", Wrong, "other_title"),
            ("Ada Fields - Tides 2 - The Glass Shore", Wrong, "other_title"),
            ("Ada Fields - Tides, Book 12: The Salt Road", Wrong, "other_volume"),
            ("Ada Fields - Tides Books 1-3", Doubtful, "pack"),
            ("Ada Fields - Tides (Complete Series)", Doubtful, "pack"),
            ("Ada Fields - Tides Trilogy: The Salt Road", Doubtful, "pack"),
            ("Ada Fields - Tides 2-3", Wrong, "other_volume"),
            ("Ada Fields - Tides Trilogy, Book 2", Wrong, "other_volume"),
            ("Ada Fields - The Salt Road (Part 1 of 2)", Doubtful, "maybe_incomplete"),
            ("Ada Fields - The Salt Road (Abridged)", Doubtful, "abridged"),
            ("Ada Fields - The Salt Road (Graphic Novel)", Wrong, "comic"),
            ("The Salt Road (Original Motion Picture Soundtrack)", Wrong, "music"),
            ("Ada Fields - The Salt Road [German]", Wrong, "other_language"),
            ("Ada Fields - The Salt Road, livre audio", Doubtful, "maybe_other_language"),
            ("Ada Fields - The Salt Road [chapitres]", Doubtful, "maybe_other_language"),
            ("Ada Fields - The Salt Road [Policier]", Doubtful, "maybe_other_language"),
            ("Ada Fields - Tides Chronicles, Book 1 - The Salt Road [Sci-Fi]", Good, ""),
            ("Ada Fields - La Route du sel", Wrong, "other_title"),
            ("Bob Fields - The Salt Road", Wrong, "other_author"),
            ("Fields of Salt Road", Wrong, "other_title"),
        ],
    );
}

#[test]
fn a_volume_that_has_the_name_of_its_series() {
    check(
        &ash(),
        &[
            ("Hugo Marchal - Cendre [FRENCH]", Good, ""),
            ("Hugo Marchal - Cendre, tome 1", Good, ""),
            ("Hugo Marchal - Le cycle de Cendre T1 - Cendre", Good, ""),
            ("Hugo Marchal - Le cycle de Cendre, livre audio", Doubtful, "pack"),
            ("Hugo Marchal - Les chroniques de Cendre, livre audio", Doubtful, "pack"),
            ("Hugo Marchal - La trilogie Cendre, livre audio", Doubtful, "pack"),
            ("Hugo Marchal - Cendre 2 FRENCH", Wrong, "other_volume"),
            ("Hugo Marchal - Cendre II FRENCH", Wrong, "other_volume"),
            ("Hugo Marchal - Cendre 1.5 FRENCH", Wrong, "other_volume"),
            ("Hugo Marchal - Cendre 1,2,3 FRENCH", Doubtful, "pack"),
            ("Hugo Marchal - Cendre 1.2.3 FRENCH", Doubtful, "pack"),
            ("Hugo.Marchal.Cendre.1.2.3.FRENCH", Doubtful, "pack"),
            ("Hugo Marchal - Cendre 2,3,4 FRENCH", Wrong, "other_volume"),
            ("Hugo Marchal - Cendre T1.-.T3 FRENCH", Doubtful, "pack"),
            ("Hugo Marchal - Cendre et Braise FRENCH", Wrong, "other_title"),
            ("Hugo Marchal - Cendre & Braise FRENCH", Wrong, "other_title"),
            ("Hugo Marchal - Le Retour de Cendre FRENCH", Wrong, "other_title"),
            ("Hugo Marchal - Cendre 2 : Le Retour de Cendre FRENCH", Wrong, "other_volume"),
            // Between dots, a number is not a part of the next one.
            ("Hugo.Marchal.Cendre.2.64kbps.FRENCH.MP3", Wrong, "other_volume"),
            ("Hugo.Marchal.Cendre.64.MP3.FRENCH", Wrong, "other_volume"),
            ("Hugo Marchal - Cendre 2 CD FRENCH", Wrong, "other_volume"),
            ("Hugo Marchal - Cendre 1-5 CD FRENCH", Doubtful, "pack"),
            ("Hugo Marchal - Cendre 1,2,3 CD FRENCH", Doubtful, "pack"),
            ("Hugo Marchal - Cendre 1.2.3 CD FRENCH", Doubtful, "pack"),
            ("Hugo Marchal - Cendre 1-5 chapitres FRENCH", Doubtful, "pack"),
            // The number is not the one of the word in the next brackets.
            ("Hugo Marchal - Cendre 2 [chapitres] FRENCH", Wrong, "other_volume"),
            ("Hugo Marchal - Cendre 1.5 (chapitres) FRENCH", Wrong, "other_volume"),
            ("Hugo Marchal - Cendre - 12 chapitres - 1,2 Go FRENCH", Good, ""),
            // It ends like the name of a team.
            ("Hugo-Marchal-Cendre-FRENCH-MP3-BRAISE", Doubtful, "unknown_words"),
            ("Hugo.Marchal.Cendre.FRENCH.MP3-Braise", Doubtful, "unknown_words"),
            ("Marchal.Cendre.FRENCH", Doubtful, "author_missing"),
        ],
    );
    let second = book("fr", "Cendre et Braise", "Hugo Marchal", "Cendre#2");
    check(
        &second,
        &[
            ("Hugo Marchal - Cendre T2 - Cendre et Braise", Good, ""),
            ("Hugo Marchal - Cendre & Braise - livre audio", Good, ""),
            ("Hugo Marchal - Cendre - livre audio", Wrong, "other_title"),
            ("Hugo Marchal - Cendre / Cendre et Braise - livre audio", Doubtful, "pack"),
            ("Hugo Marchal - Cendre + Cendre et Braise - livre audio", Doubtful, "pack"),
        ],
    );
}

#[test]
fn titles_that_only_differ_by_a_number() {
    let first = book("fr", "Le Vent (Tome I)", "Anne Durand", "");
    check(
        &first,
        &[
            ("Anne Durand - Le Vent (Tome I)", Good, ""),
            ("Anne Durand - Le Vent T01", Good, ""),
            ("Anne Durand - Le Vent (Tome II)", Wrong, "other_volume"),
            ("Anne Durand - Le Vent T10", Wrong, "other_volume"),
            ("Anne Durand - Le Vent T11", Wrong, "other_volume"),
            ("Anne Durand - Le Vent", Doubtful, "volume_missing"),
            ("Anne Durand - Le Vent, tomes 1 et 2", Doubtful, "pack"),
        ],
    );
    for (one, two) in [("(Partie 1)", "(Partie 2)"), ("(1/2)", "(2/2)"), ("(1 of 5)", "(2 of 5)")] {
        let first = book("fr", &format!("Le Vent {one}"), "Anne Durand", "");
        assert_eq!(verdict(&first, &format!("Anne Durand - Le Vent {one}")), Good);
        assert_eq!(verdict(&first, &format!("Anne Durand - Le Vent {two}")), Wrong);
        assert_eq!(verdict(&first, "Anne Durand - Le Vent"), Doubtful);
        let whole = book("fr", "Le Vent", "Anne Durand", "");
        assert_eq!(verdict(&whole, &format!("Anne Durand - Le Vent {one}")), Doubtful);
    }
    let sector = book("en", "Sector 51", "Ada Fields", "Zones#2");
    check(
        &sector,
        &[
            ("Ada Fields - Sector 51", Good, ""),
            ("Ada.Fields.Sector.51.MP3.64kbps", Good, ""),
            ("Ada Fields - Sector 2", Doubtful, "volume_missing"),
            ("Ada Fields - Sector 5", Wrong, "other_volume"),
        ],
    );
    let year = book("fr", "1987", "Anne Durand", "");
    check(
        &year,
        &[
            ("Anne Durand - 1987 (2011) FRENCH", Good, ""),
            ("Anne Durand - Contes (1987) FRENCH", Doubtful, "unknown_words"),
            ("Anne Durand - 1988 FRENCH", Wrong, "other_title"),
        ],
    );
    for title in ["Journal (1889-1939)", "Journal, 1889-1939", "Journal 1889-1939"] {
        let years = book("fr", title, "Anne Durand", "");
        check(
            &years,
            &[
                ("Anne Durand - Journal (1889-1939) FRENCH", Good, ""),
                ("Anne.Durand.Journal.1889-1939.FRENCH.MP3-NOTAG", Good, ""),
            ],
        );
        for other in ["Journal (1939-1949)", "Journal 1939-1949", "Journal", "Journal (2019)"] {
            assert_ne!(verdict(&years, &format!("Anne Durand - {other} FRENCH")), Good, "{other}");
        }
    }
    let yearly = book("fr", "Contes de sel (2019)", "Anne Durand", "");
    assert_eq!(verdict(&yearly, "Anne Durand - Contes de sel (2019)"), Good);
    assert_eq!(verdict(&yearly, "Anne Durand - Contes de sel (2020)"), Doubtful);
}

/// "Le Phare" alone is the ordinary name of the first volume, but "Le Jour de sel" is
/// only one of them.
#[test]
fn a_volume_that_is_not_the_first_must_say_its_number() {
    for (title, series) in [
        ("Le Phare, tome 2", "La Trilogie du Phare#2"),
        ("Le Phare", "La Trilogie du Phare#2"),
        ("Le Phare 2", "Les Marées#2"),
        ("Le Phare 2", "Les Marées#5"),
        ("Le Phare 2", "Le Phare#2"),
        ("Le Phare 2", ""),
        ("Le Phare, tome 2", "Les Marées#2"),
        ("Le Phare 2 (Les Marées)", "Les Marées#2"),
        ("Les Marées : Le Phare 2", "Les Marées#2"),
        ("Le Phare : La Trilogie du Phare 2", "La Trilogie du Phare#2"),
        ("La Trilogie du Phare, tome 2 : Le Phare", "La Trilogie du Phare#2"),
    ] {
        let second = book("fr", title, "Zoé Durand", series);
        check(&second, &[("Zoé Durand - Le Phare [MP3] FRENCH", Doubtful, "volume_missing")]);
        if title != "Le Phare" {
            assert_eq!(verdict(&second, &format!("Zoé Durand - {title} [MP3]")), Good, "{title}");
        }
    }
    for title in [
        "Le Jour de sel : Les Marées 2",
        "Le Jour de sel (Les Marées, tome 2)",
        "Le Jour de sel (Tome 2 des Marées)",
        "Les Marées, tome 2 : Le Jour de sel",
        "Le Jour de sel des Marées : Le Cycle des Marées 2",
    ] {
        let second = book("fr", title, "Zoé Durand", "Le Cycle des Marées#2");
        let own = if title.contains("sel des Marées") { " des Marées" } else { "" };
        check(
            &second,
            &[
                (&format!("Zoé Durand - Le Jour de sel{own} [MP3]"), Good, ""),
                ("Zoé Durand - Les Marées 2", Doubtful, "title_missing"),
                (
                    &format!("Zoé Durand - Les Marées 1 - Le Jour de sel{own}"),
                    Wrong,
                    "other_volume",
                ),
                ("Zoé Durand - Les Marées", Wrong, "other_title"),
            ],
        );
    }
    // This number is not the one of the volume, so it is a part of the title.
    for (title, series) in
        [("Sector 51: A Story of Salt", "Sector#3"), ("Tides: II, Embers", "Tides#1")]
    {
        let third = book("en", title, "Ada Fields", series);
        assert_eq!(verdict(&third, &format!("Ada Fields - {title} [MP3]")), Good, "{title}");
    }
    // Here it is no volume.
    let sector = book("en", "Sector 51", "Ada Fields", "");
    assert_eq!(verdict(&sector, "Ada Fields - Sector 51 [MP3]"), Good);
    let year = book("en", "1987", "Ada Fields", "Years#2");
    assert_eq!(verdict(&year, "Ada Fields - 1987 [MP3]"), Good);
}

#[test]
fn a_title_that_starts_with_a_letter_is_not_a_volume() {
    let first_person = book("en", "I, Lantern", "Ada Fields", "Lantern#0.1");
    check(
        &first_person,
        &[
            ("Ada Fields - I, Lantern", Good, ""),
            ("Ada Fields - Lantern 0.1 - I, Lantern", Good, ""),
            ("Ada.Fields.I.Lantern.AUDIOBOOK.MP3", Good, ""),
            ("Ada Fields - Lantern 1 - The Glass Shore", Wrong, "other_volume"),
            ("Ada Fields - Lantern I", Wrong, "other_volume"),
            ("Ada Fields - Lantern", Wrong, "other_title"),
        ],
    );
    let alone = book("en", "I, Lantern", "Ada Fields", "");
    for title in ["Ada Fields - Lantern 1", "Ada Fields - Lantern", "Ada Fields - Lantern I"] {
        assert_eq!(verdict(&alone, title), Wrong, "{title}");
    }
    let third = book("fr", "III : Braise", "Hugo Marchal", "Cendre#3");
    assert_eq!(verdict(&third, "Hugo Marchal - Cendre T3 - Braise [VF]"), Good);
    let second = book("fr", "II", "Hugo Marchal", "Cendre#2");
    assert_eq!(verdict(&second, "Hugo Marchal - Cendre II FRENCH"), Good);
    assert_ne!(verdict(&second, "Hugo Marchal - Cendre I FRENCH"), Good);
}

/// "The Lantern Series" has no article of its own, but the title has one.
#[test]
fn a_title_with_an_article_in_a_series_that_has_its_name() {
    for (language, title, series) in [
        ("en", "The Lantern", "The Lantern Series#1"),
        ("en", "The Lantern", "Lantern Saga#1"),
        ("fr", "La Tour bleue", "Le Cycle de la Tour bleue#1"),
        ("fr", "Les Nuits", "Le Cycle des Nuits#1"),
        ("fr", "Le Phare", "Le Cycle du Phare#1"),
    ] {
        let mut book = book(language, title, "Zoé Durand", series);
        for wanted in [title.to_owned(), format!("{title} (Unabridged)")] {
            book.metadata.title = wanted;
            let release = at(language, &format!("Zoé Durand - {title} [MP3]"));
            let ranked = judge(&book, release);
            assert_eq!(ranked.verdict, Good, "{title}: {:?}", ranked.reasons);
        }
        assert_ne!(verdict(&book, &format!("Zoé Durand - {title} noire")), Good, "{title}");
    }
}

#[test]
fn the_name_of_a_series_with_its_kind_and_an_article() {
    let lantern = book("en", "Lantern", "Ada Fields", "Lantern#1");
    for kind in ["Series", "Saga", "Cycle", "Chronicles"] {
        check(
            &lantern,
            &[
                (&format!("The Lantern {kind}, Book 1 - Lantern - Ada Fields"), Good, ""),
                (&format!("Ada Fields - Lantern (The Lantern {kind}, Book 1)"), Good, ""),
                (&format!("Ada Fields - The Lantern {kind}"), Doubtful, "pack"),
                (&format!("Ada Fields - The Lantern {kind}, Books 1-3"), Doubtful, "pack"),
                (&format!("The Lantern {kind}, Book 2 - Salt - Ada Fields"), Wrong, "other_volume"),
                (&format!("Ada Fields - Fall of Lantern {kind}"), Wrong, "other_title"),
                (&format!("Ada Fields - Fall of the Lantern {kind}"), Wrong, "other_title"),
                (&format!("Ada Fields - Salt and the Lantern {kind}"), Wrong, "other_title"),
            ],
        );
    }
}

#[test]
fn the_genre_of_a_book() {
    for (language, subtitle, expected) in [
        ("fr", "", Good),
        ("fr", "Science-Fiction", Good),
        // Nearly every book is one.
        ("fr", "Roman", Good),
        ("en", "Fiction", Good),
        ("en", "Novel", Good),
        ("fr", "Policier", Doubtful),
        ("fr", "Roman policier", Doubtful),
        ("en", "Historical fiction", Doubtful),
    ] {
        let mut book = book(language, "1Q84, 2", "Haruki Durand", "1Q84#2");
        book.metadata.subtitle = subtitle.to_owned();
        for title in [
            "Science-Fiction, Durand - 1Q84 - 2",
            "Haruki Durand - 1Q84 2 [Science-Fiction]",
            "Haruki Durand - 1Q84 T2 : Science-Fiction",
        ] {
            let ranked = judge(&book, at(language, title));
            assert_eq!(ranked.verdict, expected, "{subtitle} <- {title}: {:?}", ranked.reasons);
            assert_eq!(expected == Good, !ranked.reasons.contains(&"unknown_words"));
        }
    }
    // The words of the catalogue need no marks.
    let mut novel = book("fr", "Cendre", "Hugo Marchal", "");
    novel.metadata.subtitle = "Roman".to_owned();
    assert_eq!(verdict(&novel, "Hugo Marchal - Cendre [Roman policier] FRENCH"), Good);
    for book in [novel, book("fr", "Cendre : roman", "Hugo Marchal", "")] {
        assert_eq!(verdict(&book, "Hugo Marchal - Cendre roman MP3 FRENCH"), Good);
    }
}

#[test]
fn a_title_that_is_written_like_something_else() {
    // It names its series, and is not two books.
    let school = book("fr", "Zoé Marin, l'école des vents", "Anne Durand", "Zoé Marin#1");
    check(
        &school,
        &[
            ("Anne Durand - Zoé Marin, l'école des vents", Good, ""),
            ("Anne Durand - Zoé Marin, tome 2, l'école des vents", Wrong, "other_volume"),
            ("Anne Durand - Zoé Marin", Doubtful, "title_cut"),
        ],
    );
    // Its number is not the one of its series.
    let sector = book("en", "Sector 51", "Ada Fields", "Sector#2");
    check(
        &sector,
        &[
            ("Ada Fields - Sector 51", Good, ""),
            ("Ada Fields - Sector 2 - Sector 51", Good, ""),
            ("Ada Fields - Sector 2", Doubtful, "volume_missing"),
            ("Ada Fields - Sector", Doubtful, "volume_missing"),
            ("Ada Fields - Sector 1", Wrong, "other_volume"),
        ],
    );
    // "d'" is a part of it, and not of "Le cycle de".
    let shadow = book("fr", "D'ombre et d'or", "Anne Durand", "Le Cycle D'ombre et d'or#1");
    assert_eq!(verdict(&shadow, "Anne Durand - D'ombre et d'or [MP3]"), Good);
    let cycle = book("fr", "Le Cycle de la Tour, tome 1", "Anne Durand", "La Tour#1");
    assert_eq!(verdict(&cycle, "Anne Durand - La Tour, tome 1 [VF]"), Good);
    // Any series has a fourth volume.
    let fourth = book("fr", "IV", "Anne Durand", "Les Marées#4");
    check(
        &fourth,
        &[
            ("Anne Durand - Les Marées IV", Good, ""),
            ("Anne Durand - IV", Doubtful, "title_missing"),
            ("Anne Durand - Les Royaumes IV", Wrong, "other_title"),
            ("Anne Durand - V", Wrong, "other_title"),
        ],
    );
}

/// "The Lantern: A Story of Salt" is how people write the first volume, and the
/// second one may have the same subtitle.
#[test]
fn a_subtitle_that_all_the_volumes_share() {
    for title in [
        "The Lantern 2: A Story of Salt",
        "The Lantern, Book 2: A Story of Salt",
        "The Lantern: A Story of Salt (The Lantern, Book 2)",
    ] {
        let second = book("en", title, "Ada Fields", "The Lantern#2");
        check(
            &second,
            &[
                ("Ada Fields - The Lantern: A Story of Salt", Doubtful, "volume_missing"),
                ("Ada Fields - The Lantern 1: A Story of Salt", Wrong, "other_volume"),
                ("Ada Fields - The Lantern 2: A Story of Salt", Good, ""),
                ("Ada Fields - A Story of Salt", Good, ""),
            ],
        );
    }
    let part = book("en", "The Lantern, Part 2: A Story of Salt", "Ada Fields", "The Lantern#2");
    check(
        &part,
        &[
            ("Ada Fields - The Lantern, Part 2: A Story of Salt", Good, ""),
            ("Ada Fields - The Lantern, Part 1: A Story of Salt", Wrong, "other_volume"),
            ("Ada Fields - The Lantern: A Story of Salt", Doubtful, "volume_missing"),
        ],
    );
}

/// "The Lantern: A Thriller" is called "The Lantern" by everybody.
#[test]
fn a_subtitle_behind_the_name_of_the_series() {
    for (language, title, series, kind, other) in [
        ("en", "The Lantern", "The Lantern", "A Thriller", "A Mystery"),
        ("en", "The Lantern", "The Lantern Series", "A Thriller", "A Mystery"),
        ("en", "The Lantern", "", "A Thriller", "A Mystery"),
        ("fr", "Le Phare", "La Trilogie du Phare", "Un thriller", "Un polar"),
    ] {
        for rank in [1, 2] {
            let number = format!("{series}#{rank}");
            let kind_of = book(language, &format!("{title}: {kind}"), "Ada Fields", &number);
            let is_told = rank == 1 || series.is_empty();
            for (release, expected) in [
                (title.to_owned(), if is_told { Good } else { Doubtful }),
                (format!("{title}: {kind}"), if is_told { Good } else { Doubtful }),
                (format!("{title}: {other}"), Doubtful),
                (format!("{title} and Salt"), Wrong),
                (format!("{title} - Salt"), Doubtful),
            ] {
                let ranked = judge(&kind_of, at(language, &format!("Ada Fields - {release}")));
                assert_eq!(ranked.verdict, expected, "{number} <- {release}: {:?}", ranked.reasons);
            }
        }
    }
    // Nobody can tell a subtitle from the title of a volume.
    for (title, series, expected) in [
        ("The Lantern: A Story of Salt and Sand", "The Lantern#1", Doubtful),
        ("The Lantern: A Story of Salt and Sand", "The Lantern#", Doubtful),
        ("The Lantern: A Story of Salt and Sand", "The Lantern#2", Wrong),
        ("The Lantern, Book 2: A Story of Salt and Sand", "The Lantern#", Wrong),
        ("A Story of Salt and Sand: The Lantern", "The Lantern#1", Wrong),
    ] {
        let first = book("en", title, "Ada Fields", series);
        check(
            &first,
            &[
                ("Ada Fields - The Lantern", expected, ""),
                ("Ada Fields - The Lantern 3", Wrong, ""),
                ("Ada Fields - The Lantern Road", Wrong, "other_title"),
                ("Ada Fields - The Lantern: The Road", Wrong, "other_title"),
                ("Ada Fields - A Story of Salt and Sand", Good, ""),
            ],
        );
    }
    let mystery = book("en", "The Lantern: The Mystery", "Ada Fields", "The Lantern#1");
    assert_eq!(verdict(&mystery, "Ada Fields - The Lantern"), Doubtful);
    // A genre without an article may be all that tells two books apart.
    let horror = book("fr", "Contes de sel : Horreur", "Anne Durand", "Contes de sel#1");
    assert_eq!(verdict(&horror, "Anne Durand - Contes de sel : Horreur"), Good);
    assert_eq!(verdict(&horror, "Anne Durand - Contes de sel"), Doubtful);
    assert_eq!(verdict(&horror, "Anne Durand - Contes de sel : Policier"), Doubtful);
}

#[test]
fn a_title_that_is_only_a_number() {
    // It is the title of the fourth volume, and not a volume.
    let number = book("fr", "512", "Anne Durand", "Les Marées#4");
    check(
        &number,
        &[
            ("Anne Durand - 512 [FR]", Good, ""),
            ("Anne.Durand.512.FRENCH.MP3", Good, ""),
            ("Anne Durand - Les Marées 4 - 512", Good, ""),
            ("Anne Durand - Les Marées 4", Doubtful, "title_missing"),
            ("Anne Durand - Les Marées 3 - 512", Wrong, "other_volume"),
            ("Anne Durand - 513", Wrong, "other_title"),
        ],
    );
    for title in ["12/10/85", "12/10/85 (Version intégrale)", "12/10/85 : un roman"] {
        let date = book("fr", title, "Anne Durand", "");
        check(
            &date,
            &[
                ("Anne Durand - 12/10/85 [FR MP3]", Good, ""),
                ("Anne.Durand.12.10.85.FRENCH.MP3", Good, ""),
                ("Anne Durand - 12/11/85", Wrong, "other_title"),
            ],
        );
    }
}

/// Three books at once may have the name of their series, and not the one of the
/// first book.
#[test]
fn all_the_volumes_as_one_book() {
    for series in ["The Lantern Trilogy#", "The Lantern Trilogy#1", "The Lantern Trilogy#1-3"] {
        let trilogy = book("en", "The Lantern Trilogy", "Ada Fields", series);
        for title in [
            "Ada Fields - The Lantern (The Lantern Trilogy 1)",
            "Ada Fields - The Lantern Trilogy - The Lantern",
            "The Lantern - The Lantern Trilogy - Ada Fields",
        ] {
            let ranked = judge(&trilogy, at("en", title));
            assert_ne!(ranked.verdict, Good, "{series} <- {title}: {:?}", ranked.reasons);
        }
        let expected = if series.ends_with('3') { Doubtful } else { Good };
        assert_eq!(verdict(&trilogy, "Ada Fields - The Lantern Trilogy"), expected, "{series}");
    }
}

/// "à", "et" and the like are only there between two names.
#[test]
fn a_title_that_goes_on_after_the_name_of_its_series() {
    let school = book("fr", "Zoé Marin à l'école des vents", "Anne Durand", "Zoé Marin#1");
    check(
        &school,
        &[
            ("Anne Durand - Zoé Marin à l'école des vents", Good, ""),
            ("Anne Durand - Zoé Marin tome 1 - L'école des vents", Good, ""),
            ("Anne Durand - Zoé Marin T1 - À l'école des vents", Good, ""),
            ("Anne Durand - Zoé Marin 1 - École des vents", Good, ""),
            ("Anne Durand - Zoé Marin tome 2 - L'école des vents", Wrong, "other_volume"),
            ("Anne Durand - Zoé Marin tome 1 - L'école du vent", Wrong, "other_title"),
            ("Anne Durand - Zoé Marin tome 1 - Une école des vents", Wrong, "other_title"),
            // Without the series, it may be another book.
            ("Anne Durand - L'école des vents", Wrong, "other_title"),
            ("Anne Durand - L'école des vents de Zoé Marin", Wrong, "other_title"),
        ],
    );
    let gold = book("en", "Tides and the Cup of Gold", "Ada Fields", "Tides#4");
    check(
        &gold,
        &[
            ("Ada Fields - Tides 4 - The Cup of Gold", Good, ""),
            ("Ada Fields - Tides, Book 4: Cup of Gold", Good, ""),
            ("Ada Fields - Tides, The Cup of Gold", Doubtful, "pack"),
            ("Ada Fields - Tides 4 - The Cup and Gold", Wrong, "other_title"),
        ],
    );
}

/// A small word joins the name of the series to the title, unless it is its
/// article.
#[test]
fn a_title_that_goes_on_with_the_name_of_its_series() {
    let day = book("fr", "Le Jour", "Anne Durand", "Les chroniques des Vents#1");
    check(
        &day,
        &[
            ("Anne Durand - Le Jour des Vents", Wrong, "other_title"),
            ("Anne Durand - Le Jour et les Vents", Wrong, "other_title"),
            ("Anne Durand - Le Jour (chroniques des Vents 1)", Good, ""),
            ("Anne.Durand.Le.Jour.Les.Vents.1.FRENCH", Good, ""),
            ("Anne Durand Les Vents 1 Le Jour", Good, ""),
        ],
    );
}

#[test]
fn a_catalogue_that_never_ends_a_title_is_not_slow() {
    let title = format!("Zoé {}nuit", "&".repeat(490));
    let start = Instant::now();
    let endless = book("fr", &title, "Anne Durand", "Zoé#1");
    rank(&endless, vec![release(&title[..490]); 40]);
    assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());
}

/// The ways of a catalogue to write a title.
#[test]
fn what_the_catalogue_adds_to_a_title() {
    let with = |title: &str, subtitle: &str| {
        let mut book = book("fr", title, "Anne Durand", "Les Royaumes#2");
        book.metadata.subtitle = subtitle.to_owned();
        book
    };
    // Only the number that is beside the title is a part of its name.
    for (book, verdict, reason) in [
        (with("Le Jour de sel", ""), Good, ""),
        (with("Le Jour de sel : Les Royaumes 2", ""), Good, ""),
        (with("Le Jour de sel (Les Royaumes, tome 2)", ""), Good, ""),
        (with("Les Royaumes 2 : Le Jour de sel", ""), Good, ""),
        (with("Le Jour de sel, livre 2", "Les Royaumes 2"), Doubtful, "volume_missing"),
        (with("Le Jour de sel", "Une enquête, tome 2"), Good, ""),
    ] {
        let titles = [
            ("Anne Durand - Le Jour de sel", verdict, reason),
            ("Anne Durand - Les Royaumes T2 - Le Jour de sel", Good, ""),
            ("Anne Durand - Les Royaumes T1 - Les Nuits de sel", Wrong, "other_title"),
            ("Anne Durand - Les Royaumes T2", Doubtful, "title_missing"),
        ];
        check(&book, &titles);
    }
    let nameless = book("fr", "Tome 2", "Anne Durand", "Les Royaumes#2");
    check(
        &nameless,
        &[
            ("Anne Durand - Les Royaumes, tome 2", Good, ""),
            ("Anne Durand - Les Royaumes, tome 1", Wrong, "other_volume"),
            ("Anne Durand - Les Royaumes", Doubtful, "volume_missing"),
        ],
    );
    let trilogy = book("fr", "Le Jour de sel", "Anne Durand", "La Trilogie des Royaumes#2");
    check(&trilogy, &[("Anne Durand - La Trilogie des Royaumes", Doubtful, "pack")]);
    let long = book("fr", "Sel : Une histoire des mers", "Anne Durand", "");
    check(
        &long,
        &[
            ("Anne Durand - Sel - Une histoire des mers", Good, ""),
            ("Anne Durand - Sel, livre audio", Doubtful, "title_cut"),
        ],
    );
    // The genre is all that tells it from the others.
    let horror = book("fr", "Contes de sel : Horreur", "Anne Durand", "");
    check(
        &horror,
        &[
            ("Anne Durand - Contes de sel : Horreur", Good, ""),
            ("Anne Durand - Contes de sel : Horreur [Policier]", Good, ""),
            ("Anne Durand - Contes de sel : Policier", Doubtful, "title_cut"),
            ("Anne Durand - Contes de sel", Doubtful, "title_cut"),
        ],
    );
    let mut horror = book("fr", "Contes de sel", "Anne Durand", "");
    horror.metadata.subtitle = "Horreur".to_owned();
    check(
        &horror,
        &[
            ("Anne Durand - Contes de sel : Horreur", Good, ""),
            ("Anne Durand - Contes de sel : Policier", Doubtful, "unknown_words"),
            ("Anne Durand - Contes de sel [CD]", Good, ""),
        ],
    );
    let whole = book("fr", "Les Royaumes - L'intégrale", "Anne Durand", "");
    check(
        &whole,
        &[
            ("Anne Durand - Les Royaumes (Intégrale)", Doubtful, "maybe_incomplete"),
            ("Anne Durand - Les Royaumes (3 tomes)", Doubtful, "maybe_incomplete"),
            ("Anne Durand - Les Royaumes", Doubtful, "maybe_incomplete"),
            ("Anne Durand - Les Royaumes, tomes 1 et 2", Doubtful, "maybe_incomplete"),
        ],
    );
    // Only some of the volumes.
    for (title, series) in
        [("Les Royaumes - L'intégrale 2", ""), ("Les Royaumes, l'intégrale", "Les Royaumes#4-6")]
    {
        let some = book("fr", title, "Anne Durand", series);
        for release in ["Les Royaumes - Intégrale", "Les Royaumes - L'intégrale 1"] {
            assert_ne!(verdict(&some, &format!("Anne Durand - {release}")), Good, "{release}");
        }
    }
    let translated = book("fr", "Le Vent", "Zoé Petit - traductrice|Ada Fields", "");
    check(
        &translated,
        &[
            ("Ada Fields - Le Vent (Zoé Petit)", Good, ""),
            ("Zoé Petit - Le Vent", Doubtful, "author_missing"),
        ],
    );
}

#[test]
fn a_volume_that_only_the_subtitle_names() {
    let with = |subtitle: &str| {
        let mut book = book("fr", "Cendre", "Hugo Marchal", "");
        book.metadata.subtitle = subtitle.to_owned();
        book
    };
    for (subtitle, right, other) in [
        ("Tome 2", "Cendre T02", "Cendre T01"),
        ("Partie 1", "Cendre (1/2)", "Cendre (2/2)"),
        ("Une enquête, tome 2", "Cendre, tome 2", "Cendre, tome 3"),
    ] {
        let book = with(subtitle);
        assert_eq!(verdict(&book, &format!("Hugo Marchal - {right} FRENCH")), Good, "{right}");
        assert_eq!(verdict(&book, &format!("Hugo Marchal - {other} FRENCH")), Wrong, "{other}");
    }
    for subtitle in ["Tome 2", "Partie 1", "L'intégrale"] {
        assert_eq!(verdict(&with(subtitle), "Hugo Marchal - Cendre FRENCH"), Doubtful);
    }
    assert_eq!(verdict(&with("Une enquête"), "Hugo Marchal - Cendre FRENCH"), Good);
}

#[test]
fn names_are_written_in_many_ways() {
    let game = book("en", "Martel's Game", "J. R. Saint-Aubin|Eva O'Neil", "");
    for title in [
        "J.R. Saint-Aubin & Eva O'Neil - Martel's Game",
        "Martel's Game by J.R. Saint-Aubin and Eva O'Neil",
        "Saint-Aubin et O'Neil - Martel's Game [ENG]",
        "JR Saint Aubin - Martels Game",
        "J R St-Aubin - Martel s Game",
        "SAINT-AUBIN J. R. - MARTEL’S GAME",
        "Saint-Aubin - Martel's Game",
        "Eva ONeil - Martel's Game",
        "Martel\u{2019}s Game \u{2013} Eva O\u{2019}Neil",
        "Ｍartel's Game / Eva O'Neil",
    ] {
        assert_eq!(verdict(&game, title), Good, "{title}");
    }
    for title in ["K. Saint-Aubin - Martel's Game", "Neil Martel - Game", "Martel - Game"] {
        assert_ne!(verdict(&game, title), Good, "{title}");
    }
    for (author, title) in [
        ("John Fields Jr.", "John Fields - Harbour"),
        ("John Fields Jr.", "Fields, John - Harbour"),
        ("Fields Sr., John", "John Fields - Harbour"),
        ("John Fields Sr", "J. Fields - Harbour"),
    ] {
        assert_eq!(verdict(&book("en", "Harbour", author, ""), title), Good, "{author}: {title}");
    }
    let miles = book("fr", "20 000 nuits à l’Étang", "Zoé Noir", "");
    for title in ["Zoe Noir - 20000 nuits a l'etang", "20.000.Nuits.A.L.Etang.Zoe.Noir.FRENCH"] {
        assert_eq!(verdict(&miles, title), Good, "{title}");
    }
    // Written with a combining accent.
    assert_eq!(verdict(&miles, "Zoé Noir - 20 000 nuits à l'E\u{301}tang"), Good);
    // Her name is a word like another one.
    let wind = book("fr", "Le Vent", "Zoé Noir", "");
    assert_eq!(verdict(&wind, "Le Vent noir [MP3]"), Doubtful);
    assert_eq!(verdict(&wind, "Le Vent - Noir [MP3]"), Good);
}

#[test]
fn who_reads_it() {
    const WANTED: &str = "wanted_narrator";
    const OTHER: &str = "other_narrator";
    for (reader, verdict, reason) in [
        ("Paul Morel", Good, WANTED),
        ("P. Morel", Good, WANTED),
        ("Zoé Morel", Good, OTHER),
        ("Jean-Paul Petit", Good, OTHER),
        // It is not only a name.
        ("Zoé Petit extrait", Doubtful, "abridged"),
        ("Zoé Petit Dubois", Doubtful, "unknown_words"),
        ("Zoé 2", Doubtful, "unknown_words"),
        ("Zoé Petit CD1", Doubtful, "maybe_incomplete"),
        ("Zoé Petit 2", Doubtful, "unknown_words"),
        ("Zoé extrait", Doubtful, "abridged"),
    ] {
        let title = format!("Anne Durand - Les Nuits de sel, lu par {reader}");
        let ranked = judge(&nights(), release(&title));
        assert_eq!(ranked.verdict, verdict, "{title}");
        assert!(ranked.reasons.contains(&reason), "{title}: {:?}", ranked.reasons);
    }
    // A site may write "-" for every space.
    let dashes = "Anne-Durand-Les-Nuits-de-sel-lu-par-Zoe-Petit";
    assert_eq!(verdict(&nights(), dashes), Good);
    assert_eq!(verdict(&nights(), &format!("{dashes}-inconnue")), Doubtful);
    // She may be the one who was asked for.
    for (book, title) in [
        (nights(), "Anne Durand - Les Nuits de sel, lu par l'auteur"),
        (nights(), "Anne Durand - Les Nuits de sel, lu par l'autrice"),
        (road(), "Ada Fields - The Salt Road, read by the author"),
    ] {
        let ranked = judge(&book, release(title));
        assert_eq!(ranked.verdict, Good);
        assert!(!ranked.reasons.contains(&OTHER) && !ranked.reasons.contains(&WANTED));
    }
}

#[test]
fn a_play_or_a_machine_is_not_a_reader() {
    for (book, start, ends) in [
        (
            nights(),
            "Anne Durand - Les Nuits de sel",
            [
                (", lu par France Culture", "dramatized"),
                (" (fiction radiophonique)", "dramatized"),
                (" [MP3-GraphicAudio]", "dramatized"),
                (", lu par une IA", "machine_voice"),
                (", lu par synthèse vocale", "machine_voice"),
                (" (voix de synthèse)", "machine_voice"),
            ],
        ),
        (
            road(),
            "Ada Fields - The Salt Road",
            [
                (" (narrated by GraphicAudio)", "dramatized"),
                (" M4B-GraphicAudio", "dramatized"),
                (", read by Full Cast", "dramatized"),
                (", read by a full cast", "dramatized"),
                (", read by AI", "machine_voice"),
                (", narrated by Virtual Voice", "machine_voice"),
            ],
        ),
    ] {
        for (end, reason) in ends {
            let ranked = judge(&book, release(&format!("{start}{end}")));
            assert_eq!(ranked.verdict, Doubtful, "{end}: {:?}", ranked.reasons);
            assert_eq!(ranked.reasons[0], reason, "{end}");
        }
    }
}

/// Nobody can know what a word means that is not known. Neither can the code.
#[test]
fn one_word_too_many_is_never_good() {
    for (book, title) in [
        (nights(), "Anne Durand - Les Royaumes T01 - Les Nuits de sel [FRENCH] MP3 64 kbps"),
        (nights(), "Les Nuits de sel d' Anne Durand ( livre audio , 2019 )"),
        (road(), "Ada B. Fields - Tides , Book 1 - The Salt Road ( Unabridged ) [ENG] M4B"),
        (ash(), "Hugo.Marchal.Cendre.2020.FRENCH.AUDIOBOOK.MP3.64kbps"),
    ] {
        assert_eq!(verdict(&book, title), Good, "{title}");
        let gap = if title.contains(' ') { ' ' } else { '.' };
        let words: Vec<_> = title.split(gap).collect();
        for word in ["perdues", "Braise", "Glass", "T2", "Tome 3", "2-4", "ENGLISH FRENCH"] {
            for at in 0..=words.len() {
                let mut longer = words.clone();
                longer.insert(at, word);
                let longer = longer.join(&gap.to_string());
                assert_ne!(verdict(&book, &longer), Good, "{longer}");
            }
        }
    }
}

/// On a site that has this language in Prowlarr.
fn at(site: &str, title: &str) -> Release {
    Release { site_language: site.to_owned(), ..release(title) }
}

#[test]
fn the_language_of_the_site_counts_when_the_title_says_nothing() {
    const UNKNOWN: &str = "language_unknown";
    const OTHER: &str = "maybe_other_language";
    let (french, english) =
        (book("fr", "Cendre", "Hugo Marchal", ""), book("en", "Cendre", "Hugo Marchal", ""));
    let check = |book: &Wanted, site: &str, title: &str, verdict: Verdict, reason: &str| {
        let ranked = judge(book, at(site, title));
        let place = format!("{title}, on {site}, for {}", book.metadata.language);
        assert_eq!(ranked.verdict, verdict, "{place}: {:?}", ranked.reasons);
        assert!(reason.is_empty() || ranked.reasons.contains(&reason), "{place}");
    };

    let neutral = "Hugo Marchal - Cendre";
    for (site, for_french, for_english) in [
        ("fr-FR", (Good, ""), (Doubtful, OTHER)),
        ("fr-CA", (Good, ""), (Doubtful, OTHER)),
        ("de-DE", (Doubtful, OTHER), (Doubtful, OTHER)),
        // The site may hold every language.
        ("en-US", (Doubtful, UNKNOWN), (Good, "")),
        ("", (Doubtful, UNKNOWN), (Good, "")),
    ] {
        check(&french, site, neutral, for_french.0, for_french.1);
        check(&english, site, neutral, for_english.0, for_english.1);
        // What the title says is worth more, everywhere.
        for (more, for_french, for_english) in [
            ("[FRENCH]", (Good, ""), (Wrong, "other_language")),
            ("[ENG]", (Wrong, "other_language"), (Good, "")),
            ("[MULTI]", (Doubtful, OTHER), (Doubtful, OTHER)),
            ("(lu par Paul Morel)", (Good, ""), (Doubtful, OTHER)),
            ("(Unabridged)", (Doubtful, OTHER), (Good, "")),
        ] {
            let title = format!("{neutral} {more}");
            check(&french, site, &title, for_french.0, for_french.1);
            check(&english, site, &title, for_english.0, for_english.1);
        }
    }

    // The words of the book itself come after the site.
    let (nights_title, road_title) =
        ("Anne Durand - Les Nuits de sel", "Ada Fields - The Salt Road");
    for (site, for_nights, for_road) in [
        ("fr-FR", (Good, ""), (Doubtful, OTHER)),
        ("de-DE", (Doubtful, OTHER), (Doubtful, OTHER)),
        ("en-US", (Good, ""), (Good, "")),
        ("", (Good, ""), (Good, "")),
    ] {
        check(&nights(), site, nights_title, for_nights.0, for_nights.1);
        check(&road(), site, road_title, for_road.0, for_road.1);
        check(&road(), site, &format!("{road_title} [ENG]"), Good, "");
        check(&road(), site, &format!("{road_title} (Unabridged)"), Good, "");
    }
    let mut translated = nights();
    translated.metadata.language = "en".to_owned();
    check(&translated, "en-US", nights_title, Doubtful, UNKNOWN);
    check(&translated, "fr-FR", nights_title, Doubtful, OTHER);
}

#[test]
fn the_other_releases_of_a_site_that_may_hold_every_language() {
    let harbour = book("en", "Harbour", "Ada Fields", "");
    let titles = ["Ada Fields - Harbour", "Ada Fields - Harbour, lu par Paul Morel"];
    for site in ["", "en-US"] {
        let ranked = rank(&harbour, titles.map(|title| at(site, title)).to_vec());
        assert!(ranked.iter().all(|ranked| ranked.verdict == Doubtful), "{ranked:?}");
        let elsewhere = Release { indexer_id: 2, ..at(site, titles[1]) };
        assert_eq!(rank(&harbour, vec![at(site, titles[0]), elsewhere])[0].verdict, Good);
        let named = [titles[0], "Ada Fields - Harbour [FRENCH]"].map(|title| at(site, title));
        assert_eq!(rank(&harbour, named.to_vec())[0].verdict, Good);
    }
    // Unless the words of the title are English, or not at all.
    let titles = ["Ada Fields - The Salt Road", "Ada Fields - The Salt Road, lu par Paul Morel"];
    let ranked = rank(&road(), titles.map(release).to_vec());
    assert_eq!((ranked[0].verdict, ranked[1].verdict), (Good, Doubtful));
    let pond = book("en", "L\u{e9}man", "Ada Fields", "");
    assert_eq!(verdict(&pond, "Ada Fields - Leman"), Doubtful);
    // When the site has a language, its other releases change nothing.
    let titles = ["Hugo Marchal - Cendre", "Hugo Marchal - Cendre (Unabridged)"];
    let ranked = rank(&ash(), titles.map(|title| at("fr-FR", title)).to_vec());
    assert_eq!((ranked[0].verdict, ranked[1].verdict), (Good, Doubtful));
}

/// "EN MP3" says how it was made in French, and "[EN]" that it is in English.
#[test]
fn a_code_in_a_title_that_is_all_in_capitals_is_a_word() {
    assert_eq!(verdict(&nights(), "Anne Durand - Les Nuits de sel [EN] MP3"), Wrong);
    assert_eq!(verdict(&nights(), "Anne Durand - Les Nuits de sel - en MP3"), Doubtful);
    assert_eq!(verdict(&nights(), "ANNE DURAND - LES NUITS DE SEL - EN MP3"), Doubtful);
}

#[test]
fn a_language_is_written_in_many_ways() {
    for name in ["French", "français", "fre", "fr-FR", "FR"] {
        let mut book = nights();
        book.metadata.language = name.to_owned();
        assert_eq!(verdict(&book, "Anne Durand - Les Nuits de sel [VF]"), Good, "{name}");
        assert_eq!(verdict(&book, "Anne Durand - Les Nuits de sel [ENG]"), Wrong, "{name}");
        let release = at(name, "Hugo Marchal - Cendre");
        assert_eq!(judge(&ash(), release).verdict, Good, "{name}");
    }
}

#[test]
fn a_size_that_cannot_be_the_one_of_the_book() {
    let sized = |kbps: i64, title: &str| {
        let mut release = release(title);
        release.size = kbps * 10 * HOUR / 8;
        judge(&nights(), release)
    };
    let title = "Anne Durand - Les Nuits de sel";
    for (kbps, verdict, reason) in [
        (1, Wrong, "too_small"),
        (19, Wrong, "too_small"),
        (24, Good, "low_quality"),
        (64, Good, "good_quality"),
        (128, Good, "good_quality"),
        (320, Good, "heavy"),
        (900, Doubtful, "too_big"),
    ] {
        let ranked = sized(kbps, title);
        assert_eq!(ranked.verdict, verdict, "{kbps}");
        assert!(ranked.reasons.contains(&reason), "{kbps}: {:?}", ranked.reasons);
    }
    // Half of the book, or another one with it.
    let said = |kbps, said| sized(kbps, &format!("{title} [MP3 {said} kbps]"));
    for (kbps, title, reason) in [(50, 128, "smaller_than_said"), (200, 64, "bigger_than_said")] {
        let ranked = said(kbps, title);
        assert_eq!((ranked.verdict, ranked.reasons[0]), (Doubtful, reason));
    }
    assert_eq!(said(70, 64).verdict, Good);

    let of = |size: i64, duration_ms: i64, title: &str| {
        let wanted = Wanted { duration_ms, ..nights() };
        judge(&wanted, Release { size, ..release(title) })
    };
    assert_eq!(of(0, 10 * HOUR, title).verdict, Doubtful);
    assert_eq!(of(i64::MAX, 10 * HOUR, title).verdict, Doubtful);
    assert_eq!(of(i64::MAX, 1, &format!("{title} [MP3 64 kbps]")).verdict, Doubtful);
    // The catalogue does not say how long it is.
    assert_eq!(of(2_000_000, 0, "Anne Durand - Les Nuits de sel [MP3]").verdict, Wrong);
    let audio = of(200_000_000, 0, "Anne Durand - Les Nuits de sel [MP3]");
    assert_eq!((audio.verdict, audio.reasons), (Good, Vec::new()));
    let ranked = of(200_000_000, 0, title);
    assert_eq!((ranked.verdict, ranked.reasons), (Doubtful, vec!["maybe_not_audio"]));
    // Nothing is said of a quality that is not known.
    assert_eq!(of(0, 10 * HOUR, title).reasons, ["size_unknown"]);
    let pack = of(288_000_000, 10 * HOUR, "Anne Durand - Les Royaumes, tomes 1 à 5");
    assert_eq!(pack.reasons, ["pack"]);
}

#[test]
fn a_number_that_the_catalogue_does_not_know_is_a_doubt() {
    let harbour = book("fr", "Les Nuits", "Anne Durand", "");
    let ranked = judge(&harbour, release("Anne Durand - Les Nuits, tome 2"));
    assert_eq!((ranked.verdict, ranked.reasons[0]), (Doubtful, "volume_unknown"));
}

#[test]
fn all_the_volumes_at_once_are_the_last_choice() {
    let one = "Anne Durand - Les Nuits de sel";
    let all = "Anne Durand - Les Royaumes, tomes 1 à 5";
    let other = "Anne Durand - Les Royaumes T2 - Le Jour de sel";
    let verdicts = |titles: &[&str]| -> Vec<_> {
        let ranked = rank(&nights(), titles.iter().map(|title| release(title)).collect());
        ranked.into_iter().map(|ranked| (ranked.release.title, ranked.verdict)).collect()
    };
    assert_eq!(verdicts(&[other, all])[0], (all.to_owned(), Doubtful));
    assert_eq!(verdicts(&[all, one]), [(one.to_owned(), Good), (all.to_owned(), Wrong)]);
}

#[test]
fn a_wrong_release_only_says_why() {
    let titles = [
        "Anne Durand - Les Nuits de sel [M4B]",
        "Anne Durand - Les Royaumes, tomes 1 à 5 [M4B], lu par Paul Morel",
        "Anne Durand - Les Royaumes T2 - Les Nuits de sel [M4B]",
    ];
    let mut releases = titles.map(release);
    for release in &mut releases {
        (release.seeders, release.freeleech) = (Some(80), true);
    }
    let reasons = rank(&nights(), releases.to_vec()).into_iter().map(|ranked| ranked.reasons);
    let [good, pack, other] = &reasons.collect::<Vec<_>>()[..] else { panic!() };
    assert_eq!(good[..], ["good_quality", "many_seeders", "m4b", "freeleech"]);
    assert_eq!((&pack[..], &other[..]), (&["pack"][..], &["other_volume"][..]));
}

#[test]
fn the_best_release_comes_first() {
    let make = |key: &str, change: &dyn Fn(&mut Release)| {
        let mut release = release("Anne Durand - Les Nuits de sel [MP3] FR");
        release.key = key.to_owned();
        change(&mut release);
        release
    };
    let title = |suffix: &str| format!("Anne Durand - Les Nuits de sel [{suffix}] FR");
    // From the best to the worst.
    let releases = [
        make("m4b", &|release| (release.seeders, release.title) = (Some(9), title("M4B"))),
        make("narrator", &|release| {
            (release.seeders, release.title) = (Some(9), title("MP3, lu par Paul Morel"));
        }),
        make("free", &|release| (release.seeders, release.freeleech) = (Some(9), true)),
        make("more seeders", &|release| release.seeders = Some(80)),
        make("seeders", &|release| release.seeders = Some(9)),
        make("other narrator", &|release| {
            (release.seeders, release.title) = (Some(9), title("MP3, lu par Zoé Petit"));
        }),
        make("few seeders", &|_| {}),
        make("nobody says", &|release| release.seeders = None),
        make("heavy", &|release| (release.seeders, release.size) = (Some(900), 1_300_000_000)),
        make("low", &|release| (release.seeders, release.size) = (Some(900), 120_000_000)),
        make("no language", &|release| {
            (release.seeders, release.title) =
                (Some(900), "Anne Durand - Les Nuits de sel [M4B]".to_owned());
        }),
        make("doubt", &|release| {
            (release.seeders, release.title) = (Some(900), title("M4B, extrait"));
        }),
        make("dead", &|release| (release.seeders, release.title) = (Some(0), title("M4B"))),
    ];
    let expected: Vec<_> = releases.iter().map(|release| release.key.clone()).collect();
    for turn in 0..releases.len() {
        let mut mixed = releases.to_vec();
        mixed.rotate_left(turn);
        mixed.swap(0, 5);
        let ranked = rank(&nights(), mixed);
        let keys: Vec<_> = ranked.iter().map(|ranked| ranked.release.key.clone()).collect();
        assert_eq!(keys, expected);
    }
    let dead = judge(&nights(), Release { seeders: Some(0), ..release(&title("M4B")) });
    assert_eq!((dead.verdict, dead.reasons[0]), (Wrong, "no_seeders"));
}

/// Strangers write the titles, and a catalogue may be empty.
#[test]
fn strange_titles() {
    let pieces = [
        "",
        " ",
        "-",
        "#",
        "&",
        "+",
        "/",
        "(",
        "]",
        "'",
        "’",
        "½",
        "№ 5",
        "Ⅷ",
        "٣",
        "é",
        "\u{301}",
        "\0",
        "ß",
        "İ",
        "🎧",
        "沙丘",
        "1/",
        "1.",
        "99999999999999999999",
        "64kbps",
        "h",
        "12h",
        "T",
        "T02",
        "t99999999999",
        "tome",
        "part",
        "de",
        "1 of",
        "1-",
        "1,2,3",
        "read by",
        "lu par",
        "EN",
        "MP3",
        "3 en 1",
        "Les Nuits de sel",
        "Anne Durand",
        "Durand",
        "Les Royaumes",
        "Intégrale",
        "perdues",
    ];
    let mut books = vec![nights(), ash(), road(), Wanted::default()];
    books.extend(pieces.map(|piece| book(piece, piece, piece, &format!("{piece}#{piece}"))));
    // Always the same ones: a small generator is enough.
    let mut seed: u64 = 7;
    let mut next = |limit: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % limit
    };
    let titles: Vec<String> = (0..400)
        .map(|_| {
            let words: Vec<_> = (0..next(9)).map(|_| pieces[next(pieces.len())]).collect();
            words.join(["", " ", ".", " - "][next(4)])
        })
        .collect();
    for (at, book) in books.iter().enumerate() {
        let ranked = rank(book, titles.iter().map(|title| release(title)).collect());
        assert_eq!(ranked.len(), titles.len());
        let good = ranked.iter().filter(|ranked| ranked.verdict == Good);
        let is_lost = |ranked: &&Ranked| {
            // The word may be the name of who reads.
            let title = ranked.release.title.as_str();
            title.contains("perdues") && !title.contains("lu par") && !title.contains("read by")
        };
        let lost: Vec<_> = good.filter(is_lost).map(|ranked| &ranked.release.title).collect();
        assert!(lost.is_empty() || at >= 4, "{lost:?}");
    }
    assert!(rank(&nights(), Vec::new()).is_empty());
    assert_eq!(verdict(&Wanted::default(), "Anne Durand - Les Nuits de sel"), Wrong);
}

/// A language, an article, what replaces it after "Le cycle", and a name.
type Name = (&'static str, &'static str, &'static str, &'static str);

const NAMES: [Name; 20] = [
    ("en", "The ", "the ", "Lantern"),
    ("en", "", "", "Lantern"),
    ("en", "A ", "a ", "Cup of Gold"),
    ("en", "", "", "I, Lantern"),
    ("en", "The ", "the ", "Salt & the Sand"),
    ("en", "The ", "the ", "English Radio"),
    ("en", "", "", "Ada's Book"),
    ("fr", "Les ", "des ", "Nuits"),
    ("fr", "La ", "de la ", "Tour bleue"),
    ("fr", "Le ", "du ", "Phare"),
    ("fr", "L'", "de l'", "Île d'Émeraude"),
    ("fr", "Un ", "d'un ", "Été"),
    ("fr", "", "de ", "Cendre"),
    ("fr", "", "", "D'ombre et d'or"),
    ("fr", "", "de ", "Jour & Nuit"),
    ("fr", "", "de ", "II, Braise"),
    ("fr", "", "de ", "Zoé, la nuit"),
    ("fr", "", "de ", "Zoé à l'école"),
    ("fr", "", "de ", "Contes : Horreur"),
    ("fr", "", "d'", "Extrait de lune"),
];

/// What a catalogue adds to the title of the first volume. All languages use it.
const NUMBERS: [&str; 5] = ["", " 1", ", Volume 1", " (T1)", " - Vol. 1"];

const SUBTITLES: [&str; 4] = ["", "Roman", "Thriller", "Une histoire vraie"];

/// All of the releases below would take ten seconds. So each book only has one
/// in five of them, and the next book has others.
const STEP: usize = 5;

/// The series that this title may be in, and whether they have its name.
fn series((language, article, of, name): Name) -> Vec<(String, bool)> {
    let (first, _) = name.split_once([' ', ',']).unwrap_or((name, ""));
    let (cycles, others) = match language {
        "en" => (
            ["The # Series", "# Saga", "The # Trilogy"],
            [format!("Tales of {of}{name}"), "Tides".to_owned()],
        ),
        _ => (
            ["Le Cycle @", "La Saga @", "La Trilogie @"],
            [format!("Les Contes {of}{name}"), "Les Marées".to_owned()],
        ),
    };
    let same = cycles.map(|cycle| cycle.replace('#', name).replace('@', &format!("{of}{name}")));
    let same = same.into_iter().chain([format!("{article}{name}"), name.to_owned()]);
    let others = others.into_iter().chain([first.to_owned(), String::new()]);
    let others = others.filter(|other| other != name);
    same.map(|name| (name, true)).chain(others.map(|name| (name, false))).collect()
}

/// One volume of a series, as a catalogue may write it.
fn volume(name: Name, series: &str, number: &str, rank: u32) -> Wanted {
    let (language, article, _, bare) = name;
    let title = format!("{article}{bare}{}", number.replace('1', &rank.to_string()));
    book(language, &title, "Zoé Durand", &format!("{series}#{rank}"))
}

/// The releases that only say what the catalogue says of a volume.
fn exact(language: &str, title: &str, series: &str, rank: u32) -> Vec<String> {
    let (whole, by) = match language {
        "en" => ("Unabridged", "read by"),
        _ => ("Texte intégral", "lu par"),
    };
    let mut titles = vec![
        format!("Zoé Durand - {title}"),
        format!("{title} - Zoé Durand"),
        format!("{title} (Zoé Durand)"),
        format!("Zoé Durand - {title} [MP3]"),
        format!("Zoé Durand - {title} ({whole})"),
        format!("Zoé Durand - {title}, {by} Paul Morel"),
        format!("[M4B] Zoé Durand - {title} ({by} Paul Morel)"),
    ];
    if !series.is_empty() {
        titles.extend([
            format!("Zoé Durand - {series} {rank} - {title}"),
            format!("{series} {rank} - {title} - Zoé Durand [MP3]"),
            format!("Zoé Durand - {title} ({series} {rank})"),
        ]);
    }
    titles
}

fn mistake(book: &Wanted, ranked: &Ranked) -> String {
    let Metadata { title, subtitle, series, .. } = &book.metadata;
    let (release, reasons) = (&ranked.release.title, &ranked.reasons);
    format!("{title} / {series:?} / {subtitle} <- {release}: {:?} {reasons:?}", ranked.verdict)
}

/// Whatever the catalogue says of a book.
#[test]
fn a_release_that_is_written_like_the_catalogue_is_good() {
    let mut mistakes = Vec::new();
    let mut count = 0;
    let numbers = || NUMBERS.into_iter().flat_map(|number| [(number, 1), (number, 2)]);
    for (name, (series, is_same)) in NAMES
        .into_iter()
        .flat_map(|name| series(name).into_iter().map(move |series| (name, series)))
    {
        for (number, rank) in numbers() {
            count += 1;
            let mut book = volume(name, &series, number, rank);
            book.metadata.subtitle = SUBTITLES[count % SUBTITLES.len()].to_owned();
            let releases = exact(name.0, &book.metadata.title, &series, rank);
            for title in releases.iter().skip(count % STEP).step_by(STEP) {
                let ranked = judge(&book, at(name.0, title));
                // The name of its series is also the one of all the other volumes.
                let is_vague = is_same && number.is_empty() && rank > 1;
                let is_right = ranked.verdict == Good || (is_vague && ranked.verdict == Doubtful);
                if !is_right {
                    mistakes.push(mistake(&book, &ranked));
                }
            }
        }
    }
    assert!(mistakes.is_empty(), "{}", mistakes.join("\n"));
}

/// What a catalogue writes in the title itself: "@" is the title, and "#" the
/// series.
const TITLES: [(&str, [&str; 7]); 2] = [
    (
        "en",
        [
            "@: #, Book 1",
            "@ (#, Book 1)",
            "#, Book 1: @",
            "# 1 - @",
            "@ (Unabridged Edition)",
            "@: A Novel",
            "@: A Thriller",
        ],
    ),
    (
        "fr",
        [
            "@ : # 1",
            "@ (#, tome 1)",
            "#, tome 1 : @",
            "# 1 - @",
            "@ (Version intégrale)",
            "@ : un roman",
            "@ : un thriller",
        ],
    ),
];

/// With all that the catalogue writes, and with the title alone, as most people do.
#[test]
fn a_title_with_more_than_the_title_in_it() {
    let mut mistakes = Vec::new();
    let mut count = 0;
    let shapes = |language| TITLES.into_iter().filter(move |shapes| shapes.0 == language);
    for (name, (series, is_same)) in NAMES
        .into_iter()
        .flat_map(|name| series(name).into_iter().map(move |series| (name, series)))
        .filter(|(_, (series, _))| !series.is_empty())
        // Not yet: "The Lantern 1 - I, Lantern", and a series that is called "English".
        .filter(|(name, _)| !["I, Lantern", "II, Braise", "English Radio"].contains(&name.3))
    {
        let bare = volume(name, "", "", 1).metadata.title;
        for (shape, rank) in
            shapes(name.0).flat_map(|shapes| shapes.1).flat_map(|shape| [(shape, 1), (shape, 2)])
        {
            count += 1;
            let whole = shape.replace('1', &rank.to_string()).replace('#', &series);
            let whole = whole.replace('@', &bare);
            let book = book(name.0, &whole, "Zoé Durand", &format!("{series}#{rank}"));
            for (title, has_number) in [(&whole, shape.contains('1')), (&bare, false)] {
                let releases = exact(name.0, title, &series, rank);
                for release in releases.iter().skip(count % STEP).step_by(STEP) {
                    let ranked = judge(&book, at(name.0, release));
                    // It may be the first volume.
                    let is_vague = rank > 1 && !has_number && (is_same || shape.contains('1'));
                    if ranked.verdict != Good && !(is_vague && ranked.verdict == Doubtful) {
                        mistakes.push(mistake(&book, &ranked));
                    }
                }
            }
        }
    }
    assert!(mistakes.is_empty(), "{}", mistakes.join("\n"));
}

/// Neither with its own title, nor without its number.
#[test]
fn the_first_volume_is_never_good_for_another_one() {
    let mut mistakes = Vec::new();
    let mut count = 0;
    let numbers = || NUMBERS.into_iter().flat_map(|number| [2, 3, 10].map(|rank| (number, rank)));
    for (name, (series, is_same)) in NAMES
        .into_iter()
        .flat_map(|name| series(name).into_iter().map(move |series| (name, series)))
    {
        for (number, rank) in numbers() {
            count += 1;
            let book = volume(name, &series, number, rank);
            let mut releases = Vec::new();
            for first in ["", number] {
                let first = volume(name, &series, first, 1).metadata.title;
                releases.extend(exact(name.0, &first, &series, 1));
            }
            // Only the name of the series is the title of two volumes.
            if number.is_empty() && !is_same {
                let says = format!("{series} 1");
                releases.retain(|title| !series.is_empty() && title.contains(&says));
            }
            for title in releases.iter().skip(count % STEP).step_by(STEP) {
                let ranked = judge(&book, at(name.0, title));
                if ranked.verdict == Good {
                    mistakes.push(mistake(&book, &ranked));
                }
            }
        }
    }
    assert!(mistakes.is_empty(), "{}", mistakes.join("\n"));
}

/// "61 Hours" is how long it lasts, or the title of another book.
#[test]
fn a_duration_in_the_title_is_the_one_of_the_book() {
    // In minutes. The credits may be missing, or a publisher may speak first.
    for (minutes, right, wrong) in [
        (
            21 * 60 + 2,
            [
                "21h02",
                "21h02m",
                "21 h 02 min",
                "21h 2m",
                "21 hours 2 minutes",
                "21 hours, 2 minutes",
                "21 heures et 2 minutes",
                "1262 min",
                "21 h 02",
                "21:02:15",
                "21h",
                "21 hours",
                "20h40",
                "21h50",
            ],
            [
                "61 Hours",
                "61h02",
                "24 heures",
                "19 hours",
                "23h",
                "20h20",
                "22h10",
                "30 min",
                "61 h 02",
                "02:21:02",
            ],
        ),
        // "13h" and "12h" are both 12 h 40.
        (
            12 * 60 + 40,
            [
                "12h",
                "13h",
                "12 hours",
                "13 heures",
                "12h40",
                "12h41",
                "12h 40min",
                "760 minutes",
                "12 h 40",
                "12:40:59",
                "12 hours and 40 mins",
                "12h20",
                "13h10",
                "12h39m",
            ],
            [
                "11h", "14h", "61 Hours", "12h05", "13h30", "1h", "40 min", "0h40", "12 h 05",
                "13:30:00",
            ],
        ),
    ] {
        let mut ash = book("fr", "Cendre", "Hugo Marchal", "");
        ash.duration_ms = minutes * 60_000;
        let mut unknown = book("fr", "Cendre", "Hugo Marchal", "");
        unknown.duration_ms = 0;
        for shape in ["Cendre [@]", "Cendre - @", "Cendre @ MP3", "Cendre [MP3 - @]"] {
            let title = |lasts: &str| {
                let title = format!("Hugo Marchal - {} FRENCH", shape.replace('@', lasts));
                Release { size: minutes * 60 * 8000, ..release(&title) }
            };
            for lasts in right {
                let ranked = judge(&ash, title(lasts));
                assert_eq!(ranked.verdict, Good, "{shape} {lasts}: {:?}", ranked.reasons);
            }
            for lasts in wrong {
                let ranked = judge(&ash, title(lasts));
                assert_eq!(ranked.verdict, Doubtful, "{shape} {lasts}: {:?}", ranked.reasons);
                assert_eq!(ranked.reasons[0], "other_duration", "{shape} {lasts}");
            }
            // Nobody can tell.
            let ranked = judge(&unknown, title(right[0]));
            assert_eq!(ranked.verdict, Doubtful, "{shape}");
            assert!(ranked.reasons.contains(&"duration_unknown"), "{shape}");
        }
    }
    let rider = book("en", "Jack Rider", "Ada Fields", "Jack Rider#1");
    check(
        &rider,
        &[
            ("Ada Fields - Jack Rider", Good, ""),
            ("Ada Fields - Jack Rider - 10 Hours", Good, ""),
            ("Ada Fields - Jack Rider - 61 Hours", Doubtful, "other_duration"),
            ("Ada.Fields.Jack.Rider.61.Hours.MP3", Doubtful, "other_duration"),
            ("Ada Fields - Jack Rider - 61 Hours [10h02]", Doubtful, "other_duration"),
        ],
    );
    // The number beside "10 h" is not always the minutes.
    check(
        &rider,
        &[
            ("Ada Fields - Jack Rider [10 h 48 kbps]", Good, ""),
            ("Ada Fields - Jack Rider [10 h, 48 MP3]", Good, ""),
            ("Ada Fields - Jack Rider [10 h 12 CD]", Good, ""),
        ],
    );
    // The title comes first, and what is left is the duration.
    let hours = book("en", "Jack Rider: 61 Hours", "Ada Fields", "Jack Rider#14");
    check(
        &hours,
        &[
            ("Ada Fields - 61 Hours [10h02]", Good, ""),
            ("Ada Fields - 61 Hours [12h02]", Doubtful, "other_duration"),
        ],
    );
}

/// The dictionary knows all of these titles. The second one is another book.
const TECHNICAL: [(&str, &str, &str); 9] = [
    ("en", "61 Hours", "24 Hours"),
    ("fr", "24 heures", "48 heures"),
    ("fr", "3 jours", "5 jours"),
    ("en", "1793", "1794"),
    ("fr", "1984", "1985"),
    ("fr", "128 kbps", "64 kbps"),
    ("fr", "700 Mo", "350 Mo"),
    ("fr", "Thriller", "Policier"),
    ("en", "English", "French"),
];

#[test]
fn a_title_that_looks_like_something_technical() {
    let mut mistakes = Vec::new();
    for (language, title, other) in TECHNICAL {
        for (series, rank, subtitle) in
            [("", 1, ""), ("Marin", 1, "Roman"), ("Marin", 14, ""), ("Marin", 14, "Marin 14")]
        {
            for before in ["", "Marin : "] {
                // This is "Marin", in English.
                if !before.is_empty() && title == "English" {
                    continue;
                }
                let whole = format!("{before}{title}");
                let mut book = book(language, &whole, "Zoé Durand", &format!("{series}#{rank}"));
                book.metadata.subtitle = subtitle.to_owned();
                let mut judge = |title: &str, is_right: fn(Verdict) -> bool| {
                    let ranked = judge(&book, at(language, title));
                    if !is_right(ranked.verdict) {
                        mistakes.push(mistake(&book, &ranked));
                    }
                };
                for release in exact(language, &whole, series, rank) {
                    judge(&release, |verdict| verdict == Good);
                }
                for release in exact(language, &format!("{before}{other}"), series, rank) {
                    judge(&release, |verdict| verdict != Good);
                }
                judge(&format!("Zoé Durand - {title}"), |verdict| verdict != Wrong);
                judge(&format!("Zoé Durand - {other}"), |verdict| verdict == Wrong);
                judge(&format!("Zoé Durand - Marin {rank}"), |verdict| verdict != Good);
            }
        }
    }
    assert!(mistakes.is_empty(), "{}", mistakes.join("\n"));
}
