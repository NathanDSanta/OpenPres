//! What the speech engine should expect in church, per language: the books of the Bible, names
//! general engines get wrong (they prefer a common word to a name they've rarely heard) and
//! church words. The church adds its own on the Translation page (pastors, the church, places);
//! those go first. Soniox takes up to 8,000 tokens of context, about 10,000 characters.

use crate::translation::language;
use serde_json::{json, Value};

/// Room for the terms, in characters (the rest of the context is a few lines).
const MAX_CHARACTERS: usize = 7_000;

const SPANISH: &[&str] = &[
    // Books.
    "Génesis", "Éxodo", "Levítico", "Números", "Deuteronomio", "Josué", "Jueces", "Rut", "Samuel", "Reyes", "Crónicas",
    "Esdras", "Nehemías", "Ester", "Job", "Salmos", "Proverbios", "Eclesiastés", "Cantares", "Isaías", "Jeremías",
    "Lamentaciones", "Ezequiel", "Daniel", "Oseas", "Joel", "Amós", "Abdías", "Jonás", "Miqueas", "Nahúm", "Habacuc",
    "Sofonías", "Hageo", "Zacarías", "Malaquías", "Mateo", "Marcos", "Lucas", "Juan", "Hechos", "Romanos", "Corintios",
    "Gálatas", "Efesios", "Filipenses", "Colosenses", "Tesalonicenses", "Timoteo", "Tito", "Filemón", "Hebreos",
    "Santiago", "Pedro", "Judas", "Apocalipsis",
    // Names and places.
    "Melquisedec", "Nabucodonosor", "Josafat", "Ezequías", "Jeroboam", "Roboam", "Belsasar", "Sadrac", "Mesac", "Abed-nego",
    "Matusalén", "Enoc", "Abraham", "Isaac", "Jacob", "Esaú", "Ismael", "Labán", "Raquel", "Rebeca", "Agar", "Booz",
    "Noemí", "Saúl", "Jonatán", "Absalón", "Betsabé", "Urías", "Natán", "Salomón", "Elías", "Eliseo", "Naamán", "Jezabel",
    "Acab", "Nínive", "Jericó", "Jerusalén", "Belén", "Nazaret", "Galilea", "Capernaúm", "Betania", "Getsemaní", "Gólgota",
    "Calvario", "Sion", "Sinaí", "Horeb", "Canaán", "Jordán", "Babilonia", "Samaria", "Judea", "Damasco", "Antioquía",
    "Éfeso", "Corinto", "Filipos", "Tesalónica", "Patmos", "Bernabé", "Silas", "Apolos", "Priscila", "Aquila", "Lidia",
    "Nicodemo", "Zaqueo", "Lázaro", "María Magdalena", "Bartimeo", "Barrabás", "Poncio Pilato", "Herodes", "Caifás",
    "Gedeón", "Sansón", "Débora", "Rahab", "Caleb", "Aarón", "Faraón", "Moisés", "Goliat", "Pentecostés", "Emanuel",
    "Mesías", "Jehová", "Aleluya", "Hosanna", "Amén", "Maranata",
    // Church words.
    "Espíritu Santo", "Trinidad", "santificación", "justificación", "redención", "expiación", "propiciación",
    "arrepentimiento", "avivamiento", "bautismo", "Santa Cena", "evangelio", "apóstol", "profeta", "profecía", "salvación",
    "gracia", "misericordia", "alabanza", "adoración", "intercesión", "ayuno", "diezmo", "ofrenda", "congregación",
    "anciano", "diácono", "discípulo", "fariseos", "saduceos", "escribas", "publicano", "samaritano", "tabernáculo",
    "arca del pacto", "propiciatorio", "querubines", "serafines", "primicias", "unción", "ungido", "regeneración",
    "encarnación", "resurrección", "ascensión", "segunda venida", "arrebatamiento", "tribulación", "milenio",
    "Nuevo Testamento", "Antiguo Testamento", "Escrituras", "versículo", "capítulo",
];

const ENGLISH: &[&str] = &[
    // Books.
    "Genesis", "Exodus", "Leviticus", "Numbers", "Deuteronomy", "Joshua", "Judges", "Ruth", "Samuel", "Kings", "Chronicles",
    "Ezra", "Nehemiah", "Esther", "Job", "Psalms", "Proverbs", "Ecclesiastes", "Song of Solomon", "Isaiah", "Jeremiah",
    "Lamentations", "Ezekiel", "Daniel", "Hosea", "Joel", "Amos", "Obadiah", "Jonah", "Micah", "Nahum", "Habakkuk",
    "Zephaniah", "Haggai", "Zechariah", "Malachi", "Matthew", "Mark", "Luke", "John", "Acts", "Romans", "Corinthians",
    "Galatians", "Ephesians", "Philippians", "Colossians", "Thessalonians", "Timothy", "Titus", "Philemon", "Hebrews",
    "James", "Peter", "Jude", "Revelation",
    // Names and places.
    "Melchizedek", "Nebuchadnezzar", "Jehoshaphat", "Hezekiah", "Jeroboam", "Rehoboam", "Belshazzar", "Shadrach", "Meshach",
    "Abednego", "Methuselah", "Enoch", "Abraham", "Isaac", "Jacob", "Esau", "Ishmael", "Laban", "Rachel", "Rebekah", "Hagar",
    "Boaz", "Naomi", "Saul", "Jonathan", "Absalom", "Bathsheba", "Uriah", "Nathan", "Solomon", "Elijah", "Elisha", "Naaman",
    "Jezebel", "Ahab", "Nineveh", "Jericho", "Jerusalem", "Bethlehem", "Nazareth", "Galilee", "Capernaum", "Bethany",
    "Gethsemane", "Golgotha", "Calvary", "Zion", "Sinai", "Horeb", "Canaan", "Jordan", "Babylon", "Samaria", "Judea",
    "Damascus", "Antioch", "Ephesus", "Corinth", "Philippi", "Thessalonica", "Patmos", "Barnabas", "Silas", "Apollos",
    "Priscilla", "Aquila", "Lydia", "Nicodemus", "Zacchaeus", "Lazarus", "Mary Magdalene", "Bartimaeus", "Barabbas",
    "Pontius Pilate", "Herod", "Caiaphas", "Gideon", "Samson", "Deborah", "Rahab", "Caleb", "Aaron", "Pharaoh", "Moses",
    "Goliath", "Pentecost", "Immanuel", "Messiah", "Jehovah", "Hallelujah", "Hosanna", "Amen", "Maranatha",
    // Church words.
    "Holy Spirit", "Trinity", "sanctification", "justification", "redemption", "atonement", "propitiation", "repentance",
    "revival", "baptism", "Lord's Supper", "communion", "gospel", "apostle", "prophet", "prophecy", "salvation", "grace",
    "mercy", "praise", "worship", "intercession", "fasting", "tithe", "offering", "congregation", "elder", "deacon",
    "disciple", "Pharisees", "Sadducees", "scribes", "tax collector", "Samaritan", "tabernacle", "ark of the covenant",
    "mercy seat", "cherubim", "seraphim", "firstfruits", "anointing", "anointed", "regeneration", "incarnation",
    "resurrection", "ascension", "second coming", "rapture", "tribulation", "millennium", "New Testament", "Old Testament",
    "Scriptures", "verse", "chapter",
];

const ROMANIAN: &[&str] = &[
    // Books.
    "Geneza", "Exodul", "Leviticul", "Numeri", "Deuteronomul", "Iosua", "Judecători", "Rut", "Samuel", "Împărați",
    "Cronici", "Ezra", "Neemia", "Estera", "Iov", "Psalmi", "Proverbe", "Eclesiastul", "Cântarea Cântărilor", "Isaia",
    "Ieremia", "Plângerile lui Ieremia", "Ezechiel", "Daniel", "Osea", "Ioel", "Amos", "Obadia", "Iona", "Mica", "Naum",
    "Habacuc", "Țefania", "Hagai", "Zaharia", "Maleahi", "Matei", "Marcu", "Luca", "Ioan", "Faptele Apostolilor", "Romani",
    "Corinteni", "Galateni", "Efeseni", "Filipeni", "Coloseni", "Tesaloniceni", "Timotei", "Tit", "Filimon", "Evrei",
    "Iacov", "Petru", "Iuda", "Apocalipsa",
    // Names and places.
    "Melhisedec", "Nebucadnețar", "Iosafat", "Ezechia", "Ieroboam", "Roboam", "Belșațar", "Șadrac", "Meșac", "Abed-Nego",
    "Metusala", "Enoh", "Avraam", "Isaac", "Esau", "Ismael", "Laban", "Rahela", "Rebeca", "Agar", "Boaz", "Naomi", "Saul",
    "Ionatan", "Absalom", "Bat-Șeba", "Urie", "Natan", "Solomon", "Ilie", "Elisei", "Naaman", "Izabela", "Ahab", "Ninive",
    "Ierihon", "Ierusalim", "Betleem", "Nazaret", "Galileea", "Capernaum", "Betania", "Ghetsimani", "Golgota", "Sion",
    "Sinai", "Horeb", "Canaan", "Iordan", "Babilon", "Samaria", "Iudeea", "Damasc", "Antiohia", "Efes", "Corint", "Filipi",
    "Tesalonic", "Patmos", "Barnaba", "Sila", "Apolo", "Priscila", "Acuila", "Lidia", "Nicodim", "Zacheu", "Lazăr",
    "Maria Magdalena", "Bartimeu", "Baraba", "Pilat din Pont", "Irod", "Caiafa", "Ghedeon", "Samson", "Debora", "Rahav",
    "Caleb", "Aaron", "Faraon", "Moise", "Goliat", "Cincizecime", "Emanuel", "Mesia", "Iehova", "Aleluia", "Osana", "Amin",
    "Maranata",
    // Church words.
    "Duhul Sfânt", "Sfânta Treime", "sfințire", "neprihănire", "răscumpărare", "ispășire", "pocăință", "trezire", "botez",
    "Cina Domnului", "evanghelie", "apostol", "proroc", "prorocie", "mântuire", "har", "îndurare", "laudă", "închinare",
    "mijlocire", "post", "zeciuială", "dărnicie", "adunare", "păstor", "prezbiter", "diacon", "ucenic", "farisei",
    "saduchei", "cărturari", "vameș", "samaritean", "cortul întâlnirii", "chivotul legământului", "heruvimi", "serafimi",
    "pârgă", "ungere", "nașterea din nou", "întrupare", "înviere", "înălțare", "răpire", "necaz", "mileniu",
    "Noul Testament", "Vechiul Testament", "Scriptura", "verset", "capitol", "frați și surori",
];

/// The built-in words for a language (none for languages without a list).
pub fn built_in(language: &str) -> &'static [&'static str] {
    match language {
        "es" => SPANISH,
        "en" => ENGLISH,
        "ro" => ROMANIAN,
        _ => &[],
    }
}

/// What the session is about, as key-value pairs.
pub fn general(code: &str) -> Value {
    let mut general = vec![
        json!({ "key": "domain", "value": "Christian church service" }),
        json!({ "key": "topic", "value": "A sermon interpreted live, with Bible readings, prayers and announcements" }),
    ];
    if let Some(l) = language(code) {
        general.push(json!({ "key": "language", "value": l.english }));
    }
    Value::Array(general)
}

/// The church's own words, then the built-in ones, each once, within the room there is.
pub fn terms(code: &str, own: &[String]) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    let mut used = 0;
    for term in own.iter().map(String::as_str).chain(built_in(code).iter().copied()) {
        let term = term.trim();
        if term.is_empty() || terms.iter().any(|t| t.eq_ignore_ascii_case(term)) {
            continue;
        }
        used += term.chars().count() + 4;
        if used > MAX_CHARACTERS {
            break;
        }
        terms.push(term.to_string());
    }
    terms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bible_has_its_66_books() {
        // 39 + 27 books, with the numbered ones (1 and 2 Samuel...) under one name.
        for language in ["es", "en", "ro"] {
            let words = built_in(language);
            let books = words.iter().position(|w| ["Melquisedec", "Melchizedek", "Melhisedec"].contains(w)).unwrap();
            assert_eq!(books, 56, "{language}");
        }
        assert!(built_in("de").is_empty());
    }

    #[test]
    fn the_churchs_words_come_first_and_everything_fits() {
        let own = vec!["Pastor Ionescu".to_string(), "salmos".to_string()];
        let terms = terms("es", &own);
        assert_eq!(&terms[..2], ["Pastor Ionescu", "salmos"]);
        assert_eq!(terms.iter().filter(|t| t.eq_ignore_ascii_case("salmos")).count(), 1);
        assert!(terms.contains(&"Getsemaní".to_string()));
        // Up to 300 long words of its own still leave the request within Soniox's limit.
        let many: Vec<String> = (0..300).map(|i| format!("{i} {}", "x".repeat(55))).collect();
        let total: usize = super::terms("es", &many).iter().map(|t| t.chars().count() + 4).sum();
        assert!(total <= MAX_CHARACTERS);
        assert_eq!(general("ro")[2]["value"], "Romanian");
    }
}
